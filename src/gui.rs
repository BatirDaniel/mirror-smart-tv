//! egui window: pick a TV, then cast a file, a web link or the screen.

use crate::dlna::{self, Device};
use crate::media::{self, CaptureDevices, CaptureList, CaptureTarget, Media};
use crate::session::Core;
use eframe::egui;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Where the screen tab's sound comes from.
#[derive(PartialEq, Clone, Copy, Debug)]
enum Sound {
    /// System audio through ScreenCaptureKit (helper).
    Mac,
    Off,
    /// avfoundation device (index into CaptureDevices::audio); forces the avfoundation path.
    Device(usize),
}

/// Resets a "loading / busy" flag and repaints when dropped, so a background job that fails
/// or panics never leaves a spinner stuck.
struct ClearOnDrop(Arc<AtomicBool>, egui::Context);

impl Drop for ClearOnDrop {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
        self.1.request_repaint();
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    File,
    Web,
    Screen,
}

struct App {
    core: Arc<Core>,
    devices: Arc<Mutex<Vec<Device>>>,
    scanning: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
    selected: usize,
    tab: Tab,
    url: String,
    file: Option<PathBuf>,
    force_convert: bool,
    caps: Arc<Mutex<CaptureDevices>>,
    screen_sel: usize,
    sound: Sound,
    sound_defaulted: bool,
    fps: u32,
    // ScreenCaptureKit helper
    helper: bool,
    cap_list: Arc<Mutex<Option<Result<CaptureList, String>>>>,
    cap_loading: Arc<AtomicBool>,
    window_mode: bool,
    window_sel: Option<u32>,
    low_latency: bool,
    seek_val: f64,
    dragging_seek: bool,
    volume: Arc<Mutex<Option<u32>>>,
    // screen-area picker
    preview: Option<(egui::TextureHandle, u32, u32)>,
    preview_rx: Arc<Mutex<Option<Result<media::Frame, String>>>>,
    preview_loading: Arc<AtomicBool>,
    preview_for: Option<String>,
    preview_err: Option<String>,
    crop_norm: Option<[f32; 4]>,
    drag_start: Option<egui::Pos2>,
}

pub fn run() {
    let core = match Core::new() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Nu pot porni serverul media: {e}");
            std::process::exit(1);
        }
    };
    let initial_file = std::env::args().skip(1).map(PathBuf::from).find(|p| p.is_file());
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("TV Cast")
            .with_inner_size([540.0, 760.0])
            .with_min_inner_size([440.0, 520.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    let _ = eframe::run_native(
        "TV Cast",
        opts,
        Box::new(move |cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            let mut style = (*cc.egui_ctx.style()).clone();
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.button_padding = egui::vec2(12.0, 6.0);
            cc.egui_ctx.set_style(style);
            let app = App {
                core,
                devices: Arc::new(Mutex::new(vec![])),
                scanning: Arc::new(AtomicBool::new(false)),
                busy: Arc::new(AtomicBool::new(false)),
                selected: 0,
                tab: Tab::File,
                url: String::new(),
                file: initial_file,
                force_convert: false,
                caps: Arc::new(Mutex::new(CaptureDevices::default())),
                screen_sel: 0,
                sound: Sound::Off,
                sound_defaulted: false,
                fps: 30,
                helper: media::capture_helper().is_some(),
                cap_list: Arc::new(Mutex::new(None)),
                cap_loading: Arc::new(AtomicBool::new(false)),
                window_mode: false,
                window_sel: None,
                low_latency: true,
                seek_val: 0.0,
                dragging_seek: false,
                volume: Arc::new(Mutex::new(None)),
                preview: None,
                preview_rx: Arc::new(Mutex::new(None)),
                preview_loading: Arc::new(AtomicBool::new(false)),
                preview_for: None,
                preview_err: None,
                crop_norm: None,
                drag_start: None,
            };
            app.scan(&cc.egui_ctx);
            app.load_capture_list(&cc.egui_ctx);
            let caps = app.caps.clone();
            std::thread::spawn(move || *caps.lock().unwrap() = media::capture_devices());
            Ok(Box::new(app))
        }),
    );
    // Leave the TV in a clean state when the window closes.
}

impl App {
    fn scan(&self, ctx: &egui::Context) {
        if self.scanning.swap(true, Ordering::SeqCst) {
            return;
        }
        let devices = self.devices.clone();
        let scanning = self.scanning.clone();
        let core = self.core.clone();
        let ctx = ctx.clone();
        core.say("Caut televizoare în rețea…");
        std::thread::spawn(move || {
            let _done = ClearOnDrop(scanning, ctx);
            let found = dlna::discover(Duration::from_secs(4));
            core.say(if found.is_empty() {
                "Niciun TV găsit. TV-ul trebuie să fie pornit și în aceeași rețea Wi-Fi.".to_string()
            } else {
                format!("Am găsit {} dispozitiv(e).", found.len())
            });
            *devices.lock().unwrap() = found;
        });
    }

    /// `tvcast-capture list` in the background (never on the UI thread).
    fn load_capture_list(&self, ctx: &egui::Context) {
        if !self.helper || self.cap_loading.swap(true, Ordering::SeqCst) {
            return;
        }
        let list = self.cap_list.clone();
        let loading = self.cap_loading.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _done = ClearOnDrop(loading, ctx);
            let r = media::capture_list();
            *list.lock().unwrap() = Some(r);
        });
    }

    /// Snapshot for the area picker. `key` names the source ("sck:<display id>" or
    /// "av:<avfoundation index>"); the crop stays a normalized rectangle across sources.
    fn load_preview(&mut self, ctx: &egui::Context, key: String, grab: impl FnOnce() -> Result<media::Frame, String> + Send + 'static) {
        if self.preview_loading.swap(true, Ordering::SeqCst) {
            return;
        }
        if self.preview_for.as_ref() != Some(&key) {
            self.preview = None;
        }
        self.preview_for = Some(key);
        self.preview_err = None;
        let rx = self.preview_rx.clone();
        let loading = self.preview_loading.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _done = ClearOnDrop(loading, ctx);
            let r = grab();
            *rx.lock().unwrap() = Some(r);
        });
    }

    fn device(&self) -> Option<Device> {
        self.devices.lock().unwrap().get(self.selected).cloned()
    }

    /// Run a slow job (probe + SOAP) off the UI thread.
    fn job(&self, ctx: &egui::Context, label: &str, f: impl FnOnce(&Core) -> Result<String, String> + Send + 'static) {
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let core = self.core.clone();
        let busy = self.busy.clone();
        let ctx = ctx.clone();
        core.say(label);
        std::thread::spawn(move || {
            let _done = ClearOnDrop(busy, ctx);
            match f(&core) {
                Ok(msg) => core.say(msg),
                Err(e) => core.say(format!("⚠ {e}")),
            }
        });
    }

    fn cast(&self, ctx: &egui::Context, make: impl FnOnce() -> Result<Media, String> + Send + 'static) {
        let Some(dev) = self.device() else {
            self.core.say("⚠ Alege mai întâi un TV.");
            return;
        };
        let volume = self.volume.clone();
        self.job(ctx, "Pregătesc…", move |core| {
            let m = make()?;
            let how = if m.is_stream() { "convertit live" } else { "fișier original" };
            let title = m.title.clone();
            core.say(format!("Trimit „{title}” la {}…", dev.name));
            core.cast(&crate::tv::Tv::Dlna(dev.clone()), m, 0.0)?;
            core.say(format!("Aștept ca TV-ul să preia „{title}”…"));
            if let Err(e) = core.check_delivery() {
                let _ = core.stop();
                return Err(e);
            }
            *volume.lock().unwrap() = dev.volume();
            Ok(format!("▶ „{title}” rulează pe {} ({how})", dev.name))
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(500));

        // Drag & drop a file anywhere on the window → cast it.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if let Some(p) = dropped.into_iter().next() {
            self.tab = Tab::File;
            self.file = Some(p.clone());
            let fc = self.force_convert;
            self.cast(ctx, move || media::from_file(&p, fc));
        }

        if !self.sound_defaulted {
            if self.helper {
                // ScreenCaptureKit takes the Mac's sound directly: no BlackHole needed.
                self.sound = Sound::Mac;
                self.sound_defaulted = true;
            } else {
                let caps = self.caps.lock().unwrap();
                if !caps.audio.is_empty() {
                    self.sound = caps.audio.iter().position(|(_, n)| n.contains("BlackHole")).map(Sound::Device).unwrap_or(Sound::Off);
                    self.sound_defaulted = true;
                }
            }
        }

        let busy = self.busy.load(Ordering::SeqCst);
        let scanning = self.scanning.load(Ordering::SeqCst);

        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.add_space(4.0);
            let st = self.core.status.lock().unwrap().clone();
            ui.horizontal_wrapped(|ui| {
                if busy || scanning {
                    ui.spinner();
                }
                ui.label(egui::RichText::new(st).small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("📄 Jurnal").on_hover_text(crate::log::path().display().to_string()).clicked() {
                        let _ = std::process::Command::new("open").arg("-a").arg("Console").arg(crate::log::path()).spawn();
                    }
                });
            });
            ui.add_space(2.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
          egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(6.0);
            ui.heading(egui::RichText::new("📺 TV Cast").size(26.0).strong());
            ui.label(egui::RichText::new("Trimite video, linkuri web sau ecranul Mac-ului pe televizor.").weak());
            ui.add_space(6.0);

            // ---- TV picker
            egui::Frame::group(ui.style()).rounding(8.0).inner_margin(10.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Televizor").strong());
                    let devs = self.devices.lock().unwrap().clone();
                    if self.selected >= devs.len() {
                        self.selected = 0;
                    }
                    let text = devs.get(self.selected).map(|d| d.label()).unwrap_or_else(|| {
                        if scanning { "Caut…".into() } else { "Niciun TV găsit".into() }
                    });
                    egui::ComboBox::from_id_salt("tv")
                        .width(ui.available_width() - 60.0)
                        .selected_text(text)
                        .show_ui(ui, |ui| {
                            for (i, d) in devs.iter().enumerate() {
                                ui.selectable_value(&mut self.selected, i, d.label());
                            }
                        });
                    if ui.add_enabled(!scanning, egui::Button::new("🔄")).on_hover_text("Caută din nou").clicked() {
                        self.scan(ctx);
                    }
                });
                if let Some(d) = self.device() {
                    ui.label(egui::RichText::new(format!("{} · {}", d.manufacturer, d.model)).small().weak());
                }
            });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::File, egui::RichText::new("🎞  Fișier").size(15.0));
                ui.selectable_value(&mut self.tab, Tab::Web, egui::RichText::new("🌐  Link web").size(15.0));
                ui.selectable_value(&mut self.tab, Tab::Screen, egui::RichText::new("🖥  Ecran").size(15.0));
            });

            egui::Frame::group(ui.style()).rounding(8.0).inner_margin(12.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                match self.tab {
                    Tab::File => {
                        ui.label("Video, muzică sau poze. Poți și trage un fișier peste fereastră.");
                        ui.horizontal(|ui| {
                            if ui.button("Alege fișier…").clicked() {
                                if let Some(p) = rfd::FileDialog::new()
                                    .add_filter("Media", &["mp4", "m4v", "mov", "mkv", "avi", "webm", "wmv", "ts", "mts", "m2ts", "mpg", "mpeg", "flv", "3gp", "mp3", "m4a", "wav", "flac", "aac", "ogg", "opus", "jpg", "jpeg", "png", "heic", "webp", "gif"])
                                    .add_filter("Toate", &["*"])
                                    .pick_file()
                                {
                                    self.file = Some(p);
                                }
                            }
                            let name = self.file.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "niciun fișier".into());
                            ui.label(egui::RichText::new(name).monospace());
                        });
                        let can = self.file.is_some() && !busy;
                        if ui.add_enabled(can, egui::Button::new(egui::RichText::new("▶  Trimite la TV").size(16.0).strong())).clicked() {
                            let p = self.file.clone().unwrap();
                            let fc = self.force_convert;
                            self.cast(ctx, move || media::from_file(&p, fc));
                        }
                    }
                    Tab::Web => {
                        ui.label("Link direct (.mp4, .m3u8…) sau pagină cu video (YouTube, Vimeo… prin yt-dlp).");
                        let resp = ui.add(egui::TextEdit::singleline(&mut self.url).hint_text("https://…").desired_width(f32::INFINITY));
                        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if media::find_tool("yt-dlp").is_none() {
                            ui.label(egui::RichText::new("Pentru pagini web (YouTube etc.) instalează yt-dlp:  brew install yt-dlp").small().weak());
                        }
                        let can = !self.url.trim().is_empty() && !busy;
                        if ui.add_enabled(can, egui::Button::new(egui::RichText::new("▶  Trimite la TV").size(16.0).strong())).clicked() || (enter && can) {
                            let u = self.url.clone();
                            let fc = self.force_convert;
                            self.cast(ctx, move || media::from_url(&u, fc));
                        }
                    }
                    Tab::Screen => {
                        let caps = self.caps.lock().unwrap().clone();
                        let list = self.cap_list.lock().unwrap().clone();
                        let list_loading = self.cap_loading.load(Ordering::SeqCst);
                        let (cl, list_err) = match list {
                            Some(Ok(l)) => (Some(l), None),
                            Some(Err(e)) => (None, Some(e)),
                            None => (None, None),
                        };
                        if !self.helper {
                            self.window_mode = false;
                        }
                        if self.window_mode && matches!(self.sound, Sound::Device(_)) {
                            self.sound = Sound::Mac;
                        }
                        // ScreenCaptureKit helper, unless an avfoundation sound device (BlackHole…) is chosen.
                        let use_sck = self.helper && !matches!(self.sound, Sound::Device(_));
                        let display_names: Vec<String> = if use_sck {
                            cl.as_ref().map(|l| l.displays.iter().map(|d| d.name.clone()).collect()).unwrap_or_default()
                        } else {
                            caps.screens.iter().map(|s| s.1.clone()).collect()
                        };
                        if self.screen_sel >= display_names.len() {
                            self.screen_sel = 0;
                        }
                        if let (Some(l), Some(id)) = (&cl, self.window_sel) {
                            if !l.windows.iter().any(|w| w.id == id) {
                                self.window_sel = None;
                            }
                        }

                        ui.label("Trimite tot ecranul, o zonă din el sau o singură fereastră.");
                        egui::Grid::new("scr").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                            ui.label("Sursă");
                            ui.horizontal(|ui| {
                                ui.selectable_value(&mut self.window_mode, false, "🖥 Tot ecranul");
                                let r = ui.add_enabled(self.helper, egui::SelectableLabel::new(self.window_mode, "🗔 O fereastră"));
                                let r = if self.helper { r } else { r.on_disabled_hover_text("Lipsește tvcast-capture: reinstalează TV Cast.") };
                                if r.clicked() {
                                    self.window_mode = true;
                                }
                                if self.helper
                                    && ui.add_enabled(!list_loading, egui::Button::new("🔄")).on_hover_text("Reîncarcă lista de ecrane și ferestre").clicked()
                                {
                                    self.load_capture_list(ctx);
                                    self.preview_for = None; // fresh snapshot too
                                }
                                if list_loading {
                                    ui.spinner();
                                }
                            });
                            ui.end_row();

                            if self.window_mode {
                                ui.label("Fereastră");
                                let windows = cl.as_ref().map(|l| l.windows.clone()).unwrap_or_default();
                                let name = |w: &media::CaptureWindow| {
                                    if w.on_screen {
                                        w.label(45)
                                    } else {
                                        format!("{} (alt desktop)", w.label(40))
                                    }
                                };
                                let selected = self.window_sel.and_then(|id| windows.iter().find(|w| w.id == id)).map(name);
                                egui::ComboBox::from_id_salt("window")
                                    .width(ui.available_width().max(200.0))
                                    .height(360.0)
                                    .selected_text(selected.unwrap_or_else(|| {
                                        if list_loading { "Încarc ferestrele…".into() } else if windows.is_empty() { "Nicio fereastră".into() } else { "Alege o fereastră…".into() }
                                    }))
                                    .show_ui(ui, |ui| {
                                        for w in &windows {
                                            ui.selectable_value(&mut self.window_sel, Some(w.id), name(w))
                                                .on_hover_text(format!("{} — {} ({}×{})", w.app, w.title, w.width, w.height));
                                        }
                                    });
                                ui.end_row();
                            } else if display_names.len() > 1 {
                                ui.label("Ecran");
                                let before = self.screen_sel;
                                egui::ComboBox::from_id_salt("screen")
                                    .selected_text(display_names.get(self.screen_sel).cloned().unwrap_or("—".into()))
                                    .show_ui(ui, |ui| {
                                        for (i, n) in display_names.iter().enumerate() {
                                            ui.selectable_value(&mut self.screen_sel, i, n);
                                        }
                                    });
                                if self.screen_sel != before {
                                    self.crop_norm = None;
                                }
                                ui.end_row();
                            }

                            ui.label("Sunet");
                            let sound_name = |s: Sound| match s {
                                Sound::Mac => "Sunetul Mac-ului".to_string(),
                                Sound::Off => "Fără sunet".to_string(),
                                Sound::Device(i) => caps.audio.get(i).map(|a| a.1.clone()).unwrap_or("Fără sunet".into()),
                            };
                            egui::ComboBox::from_id_salt("audio").selected_text(sound_name(self.sound)).show_ui(ui, |ui| {
                                if self.helper {
                                    ui.selectable_value(&mut self.sound, Sound::Mac, sound_name(Sound::Mac));
                                }
                                ui.selectable_value(&mut self.sound, Sound::Off, sound_name(Sound::Off));
                                if !self.window_mode {
                                    for i in 0..caps.audio.len() {
                                        let r = ui.selectable_value(&mut self.sound, Sound::Device(i), sound_name(Sound::Device(i)));
                                        if self.helper {
                                            r.on_hover_text("Dispozitiv audio (ex. BlackHole): folosește vechiul mod de captură, fără ferestre.");
                                        }
                                    }
                                }
                            });
                            ui.end_row();

                            ui.label("Cadre/s");
                            ui.horizontal(|ui| {
                                ui.selectable_value(&mut self.fps, 24, "24");
                                ui.selectable_value(&mut self.fps, 30, "30");
                                ui.selectable_value(&mut self.fps, 60, "60");
                            });
                            ui.end_row();

                            if use_sck {
                                ui.label("Calitate");
                                ui.checkbox(&mut self.low_latency, "Latență mică").on_hover_text(
                                    "Bifat: 1280×720, mai puține date, imaginea ajunge mai repede.\nDebifat: 1920×1080, imagine mai clară.",
                                );
                                ui.end_row();
                            }
                        });

                        let hint = |ui: &mut egui::Ui, t: &str| {
                            ui.label(egui::RichText::new(t).small().weak());
                        };
                        if self.window_mode {
                            hint(ui, "Se trimite doar fereastra aleasă, chiar dacă e acoperită de alte ferestre. Ferestrele de pe alt desktop sau minimizate nu pot fi transmise live: pentru ele alege „Tot ecranul”.");
                            if let Some(w) = cl.as_ref().and_then(|l| l.windows.iter().find(|w| Some(w.id) == self.window_sel)) {
                                if !w.on_screen {
                                    ui.colored_label(egui::Color32::from_rgb(255, 180, 80), "⚠ Fereastra e pe alt desktop sau minimizată: TV-ul va primi imagine neagră până o aduci pe desktopul curent.");
                                }
                            }
                        } else if use_sck {
                            hint(ui, "„Tot ecranul” urmărește desktopul activ: când glisezi stânga / dreapta între desktopuri pe Mac, TV-ul arată desktopul nou. Fereastra TV Cast nu apare pe TV.");
                        }

                        // ---- area picker on a snapshot of the chosen screen (full-screen mode only)
                        if let Some(r) = self.preview_rx.lock().unwrap().take() {
                            match r {
                                Ok(f) => {
                                    let img = egui::ColorImage::from_rgba_unmultiplied([f.w as usize, f.h as usize], &f.rgba);
                                    let tex = ctx.load_texture("screen-preview", img, egui::TextureOptions::LINEAR);
                                    self.preview = Some((tex, f.full_w, f.full_h));
                                }
                                Err(e) => self.preview_err = Some(e),
                            }
                        }
                        let loading = self.preview_loading.load(Ordering::SeqCst);
                        // Which snapshot source matches what will be sent.
                        let sck_display = cl.as_ref().and_then(|l| l.displays.get(self.screen_sel).cloned());
                        let av_index = caps.screens.get(self.screen_sel).or(caps.screens.first()).map(|s| s.0.clone());
                        let preview_key = if use_sck {
                            sck_display.as_ref().map(|d| format!("sck:{}", d.id))
                        } else {
                            av_index.as_ref().map(|i| format!("av:{i}"))
                        };
                        let start_preview = |app: &mut App, ctx: &egui::Context| {
                            let Some(key) = preview_key.clone() else { return };
                            if use_sck {
                                let d = sck_display.clone().unwrap();
                                app.load_preview(ctx, key, move || media::grab_display_frame(d.id, d.width, d.height));
                            } else {
                                let idx = av_index.clone().unwrap();
                                app.load_preview(ctx, key, move || media::grab_frame(&idx));
                            }
                        };
                        let preview_ok = preview_key.is_some() && self.preview_for == preview_key;
                        if !self.window_mode {
                            if preview_key.is_some() && self.preview_for != preview_key && !loading {
                                start_preview(self, ctx);
                            }
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Zonă").strong());
                                if ui.selectable_label(self.crop_norm.is_none(), "Tot ecranul").clicked() {
                                    self.crop_norm = None;
                                }
                                if ui.selectable_label(self.crop_norm == Some([0.0, 0.0, 0.5, 1.0]), "Stânga").clicked() {
                                    self.crop_norm = Some([0.0, 0.0, 0.5, 1.0]);
                                }
                                if ui.selectable_label(self.crop_norm == Some([0.5, 0.0, 0.5, 1.0]), "Dreapta").clicked() {
                                    self.crop_norm = Some([0.5, 0.0, 0.5, 1.0]);
                                }
                                if ui.add_enabled(!loading && preview_key.is_some(), egui::Button::new("📷")).on_hover_text("Fă o captură nouă").clicked() {
                                    start_preview(self, ctx);
                                }
                            });
                            let preview = self.preview.clone().filter(|_| preview_ok);
                            if let Some((tex, fw, fh)) = preview {
                                let aspect = fh as f32 / fw as f32;
                                let mut w = ui.available_width();
                                let mut h = w * aspect;
                                if h > 280.0 {
                                    h = 280.0;
                                    w = h / aspect;
                                }
                                let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::drag());
                                let resp = resp.on_hover_cursor(egui::CursorIcon::Crosshair);
                                let painter = ui.painter_at(rect);
                                painter.image(tex.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                                let to_norm = |p: egui::Pos2| {
                                    egui::pos2(((p.x - rect.min.x) / rect.width()).clamp(0.0, 1.0), ((p.y - rect.min.y) / rect.height()).clamp(0.0, 1.0))
                                };
                                if resp.drag_started() {
                                    self.drag_start = resp.interact_pointer_pos();
                                }
                                if let (Some(a), Some(b)) = (self.drag_start, resp.interact_pointer_pos()) {
                                    if resp.dragged() || resp.drag_stopped() {
                                        let (a, b) = (to_norm(a), to_norm(b));
                                        let n = [a.x.min(b.x), a.y.min(b.y), (a.x - b.x).abs(), (a.y - b.y).abs()];
                                        if n[2] > 0.03 && n[3] > 0.03 {
                                            self.crop_norm = Some(n);
                                        }
                                    }
                                }
                                if resp.drag_stopped() {
                                    self.drag_start = None;
                                }
                                if let Some(n) = self.crop_norm {
                                    let sel = egui::Rect::from_min_size(
                                        egui::pos2(rect.min.x + n[0] * rect.width(), rect.min.y + n[1] * rect.height()),
                                        egui::vec2(n[2] * rect.width(), n[3] * rect.height()),
                                    );
                                    let dim = egui::Color32::from_black_alpha(160);
                                    painter.rect_filled(egui::Rect::from_min_max(rect.min, egui::pos2(rect.max.x, sel.min.y)), 0.0, dim);
                                    painter.rect_filled(egui::Rect::from_min_max(egui::pos2(rect.min.x, sel.max.y), rect.max), 0.0, dim);
                                    painter.rect_filled(egui::Rect::from_min_max(egui::pos2(rect.min.x, sel.min.y), egui::pos2(sel.min.x, sel.max.y)), 0.0, dim);
                                    painter.rect_filled(egui::Rect::from_min_max(egui::pos2(sel.max.x, sel.min.y), egui::pos2(rect.max.x, sel.max.y)), 0.0, dim);
                                    painter.rect_stroke(sel, 0.0, egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(90, 200, 255)));
                                    let c = media::Crop::from_norm(n, fw, fh);
                                    let unit = if use_sck { "puncte" } else { "px" };
                                    ui.label(egui::RichText::new(format!("Zona aleasă: {}×{} {unit}, de la ({}, {}). Trage din nou ca s-o schimbi.", c.w, c.h, c.x, c.y)).small().weak());
                                } else {
                                    hint(ui, "Trage cu mouse-ul pe imagine ca să trimiți doar o parte din ecran.");
                                }
                            } else if loading {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label("Fac o captură a ecranului…");
                                });
                            }
                        }
                        let err = self.preview_err.clone().filter(|_| !self.window_mode).or(list_err.clone());
                        if let Some(e) = err {
                            ui.colored_label(egui::Color32::from_rgb(255, 180, 80), format!("⚠ {e}"));
                            if ui.button("Deschide setările „Înregistrare ecran”").clicked() {
                                let _ = std::process::Command::new("open")
                                    .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
                                    .spawn();
                            }
                        }

                        match self.sound {
                            Sound::Mac => hint(ui, "Cu „Sunetul Mac-ului” nu mai e nevoie de BlackHole: lasă ieșirea audio a Mac-ului pe difuzoare sau căști, sunetul ajunge oricum la TV."),
                            Sound::Device(i) if caps.audio.get(i).map(|a| a.1.contains("BlackHole")).unwrap_or(false) => hint(
                                ui,
                                "Ca sunetul să ajungă la TV, pune ieșirea audio a Mac-ului pe BlackHole 2ch (sau un Multi-Output Device cu BlackHole).",
                            ),
                            _ => {}
                        }
                        if !use_sck && caps.screens.is_empty() {
                            hint(ui, "Nu găsesc ecrane (e instalat ffmpeg?).");
                        }

                        let window = self.window_sel.and_then(|id| cl.as_ref()?.windows.iter().find(|w| w.id == id).cloned());
                        let can = !busy
                            && if self.window_mode {
                                window.is_some()
                            } else if use_sck {
                                sck_display.is_some()
                            } else {
                                av_index.is_some() && (self.crop_norm.is_none() || preview_ok)
                            };
                        let label = if self.window_mode {
                            "▶  Trimite fereastra"
                        } else if self.crop_norm.is_some() {
                            "▶  Trimite zona aleasă"
                        } else {
                            "▶  Începe oglindirea"
                        };
                        if ui.add_enabled(can, egui::Button::new(egui::RichText::new(label).size(16.0).strong())).clicked() {
                            let fps = self.fps;
                            let mac_audio = self.sound == Sound::Mac;
                            let low_latency = self.low_latency;
                            if self.window_mode {
                                let w = window.unwrap();
                                self.cast(ctx, move || media::capture(CaptureTarget::Window(w.id), w.label(60), mac_audio, fps, low_latency, None, None));
                            } else if use_sck {
                                let d = sck_display.clone().unwrap();
                                let crop = self.crop_norm;
                                let title = if crop.is_some() { "Zonă din ecranul Mac-ului".to_string() } else { "Ecranul Mac-ului".to_string() };
                                self.cast(ctx, move || {
                                    media::capture(CaptureTarget::Display(d.id), title, mac_audio, fps, low_latency, crop, Some((d.width, d.height)))
                                });
                            } else {
                                let v = av_index.clone().unwrap();
                                let a = match self.sound {
                                    Sound::Device(i) => caps.audio.get(i).map(|a| a.0.clone()),
                                    _ => None,
                                };
                                let crop = match (self.crop_norm, &self.preview) {
                                    (Some(n), Some((_, fw, fh))) => Some(media::Crop::from_norm(n, *fw, *fh)),
                                    _ => None,
                                };
                                self.cast(ctx, move || media::screen(&v, a.as_deref(), fps, crop));
                            }
                        }
                    }
                }
                if self.tab != Tab::Screen {
                    ui.checkbox(&mut self.force_convert, "Convertește mereu (dacă TV-ul refuză fișierul)");
                }
            });

            // ---- Now playing
            let session = self.core.session.lock().unwrap().clone();
            if let Some(s) = session {
                ui.add_space(4.0);
                egui::Frame::group(ui.style()).rounding(8.0).inner_margin(12.0).fill(ui.visuals().faint_bg_color).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let tv = self.core.tv.lock().unwrap().clone();
                    let (pos, dur) = self.core.progress();
                    let state = match tv.state.as_str() {
                        "PLAYING" => "▶ Rulează",
                        "PAUSED_PLAYBACK" => "⏸ Pauză",
                        "TRANSITIONING" => "⏳ Se încarcă",
                        "STOPPED" => "⏹ Oprit",
                        "NO_MEDIA_PRESENT" => "⏹ Nimic",
                        "" => "…",
                        x => x,
                    };
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(&s.media.title).strong().size(15.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(state));
                    });
                    ui.label(egui::RichText::new(format!("pe {}", s.device.name())).small().weak());

                    if let Some(d) = dur.filter(|_| s.media.can_seek()) {
                        if !self.dragging_seek {
                            self.seek_val = pos.min(d);
                        }
                        ui.horizontal(|ui| {
                            ui.label(dlna::fmt_time(self.seek_val));
                            ui.spacing_mut().slider_width = ui.available_width() - 80.0;
                            let r = ui.add(egui::Slider::new(&mut self.seek_val, 0.0..=d).show_value(false));
                            self.dragging_seek = r.dragged();
                            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                                let t = self.seek_val;
                                self.job(ctx, &format!("Sar la {}…", dlna::fmt_time(t)), move |core| {
                                    core.seek(t).map(|_| format!("▶ De la {}", dlna::fmt_time(t)))
                                });
                            }
                            ui.label(dlna::fmt_time(d));
                        });
                    } else if s.media.kind != media::Kind::Image {
                        ui.label(format!("{}  (live)", dlna::fmt_time(pos)));
                    }

                    ui.horizontal(|ui| {
                        let paused = tv.state == "PAUSED_PLAYBACK";
                        let dev = s.device.clone();
                        if s.media.kind != media::Kind::Image && ui.button(if paused { "▶ Continuă" } else { "⏸ Pauză" }).clicked() {
                            self.job(ctx, "…", move |_| if paused { dev.play().map(|_| "▶".into()) } else { dev.pause().map(|_| "⏸ Pauză".into()) });
                        }
                        if ui.button("⏹ Stop").clicked() {
                            self.job(ctx, "Opresc…", |core| core.stop().map(|_| "⏹ Oprit".into()));
                        }
                        let mut vol = *self.volume.lock().unwrap();
                        if let Some(v) = vol.as_mut() {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let r = ui.add(egui::Slider::new(v, 0..=100).show_value(true));
                                ui.label("🔊");
                                if r.drag_stopped() || (r.changed() && !r.dragged()) {
                                    let nv = *v;
                                    let dev = s.device.clone();
                                    std::thread::spawn(move || {
                                        let _ = dev.set_volume(nv);
                                    });
                                }
                            });
                            *self.volume.lock().unwrap() = Some(*v);
                        }
                    });
                });
            }
          });
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = self.core.stop();
    }
}
