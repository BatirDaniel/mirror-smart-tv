//! `tvcast ui-server`: the engine behind the native SwiftUI window.
//!
//! Protocol: one JSON object per line. Commands arrive on stdin, events leave on stdout.
//! Nothing else may be printed to stdout in this mode (logs go to stderr / TVCast.log).
//!
//! Commands (`cmd`):
//!   discover | capture_list | stop | pause | resume
//!   cast { device: <key>, source: {...}, mac_audio, low_latency, fps }
//!     source = {type:"file", path, convert} | {type:"url", url, convert}
//!            | {type:"display", id, crop:[x,y,w,h] (0..1) | null, width, height (points)}
//!            | {type:"window", id, title}
//!   seek { secs } | volume { value } | language { lang }   (lang = "ro", "zh-Hans"…; "en" = English)
//! Events (`ev`):
//!   devices { devices:[{key,name,ip,model,type}], scanning }   type = "dlna" | "cast"
//!   capture { displays:[...], windows:[...] } | capture { error }
//!   status { text, busy, error }
//!   session { active, title, device, state, position, duration, can_seek, live, kind, volume }
//!   tools { ffmpeg, ytdlp, helper }

use crate::dlna;
use crate::media::{self, CaptureTarget, Kind, Media, Target};
use crate::tv::Tv;
use crate::i18n::{tr, trf};
use crate::session::Core;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Ui {
    core: Arc<Core>,
    devices: Mutex<Vec<Tv>>,
    busy: AtomicBool,
    scanning: AtomicBool,
    volume: Mutex<Option<u32>>,
    out: Mutex<std::io::Stdout>,
}

impl Ui {
    fn send(&self, v: Value) {
        let mut o = self.out.lock().unwrap();
        let _ = writeln!(o, "{v}");
        let _ = o.flush();
    }

    fn status(&self, text: impl Into<String>, error: bool) {
        let text = text.into();
        *self.core.status.lock().unwrap() = text.clone();
        crate::log::log(format!("[ui] {text}"));
        self.send(json!({"ev":"status","text":text,"busy":self.busy.load(Ordering::SeqCst),"error":error}));
    }

    fn send_devices(&self) {
        let devs: Vec<Value> = self
            .devices
            .lock()
            .unwrap()
            .iter()
            .map(|d| json!({"key":d.key(),"name":clean_name(d.name()),"ip":d.ip().to_string(),"model":d.model(),"type":d.kind()}))
            .collect();
        self.send(json!({"ev":"devices","devices":devs,"scanning":self.scanning.load(Ordering::SeqCst)}));
    }

    fn session_event(&self) -> Value {
        let s = self.core.session.lock().unwrap().clone();
        let Some(s) = s else { return json!({"ev":"session","active":false}) };
        let tv = self.core.tv.lock().unwrap().clone();
        let (pos, dur) = self.core.progress();
        let kind = match s.media.kind {
            Kind::Video => "video",
            Kind::Audio => "audio",
            Kind::Image => "image",
        };
        json!({
            "ev":"session","active":true,"title":s.media.title,"device":clean_name(s.device.name()),"device_type":s.device.kind(),
            "state":tv.state,"position":pos,"duration":dur,"can_seek":s.media.can_seek(),
            "live":s.media.is_live(),"kind":kind,"volume":*self.volume.lock().unwrap()
        })
    }
}

/// "[TV][LG]LG TV" → "LG TV".
fn clean_name(n: &str) -> String {
    let mut s = n.trim();
    while s.starts_with('[') {
        match s.find(']') {
            Some(i) => s = s[i + 1..].trim_start(),
            None => break,
        }
    }
    if s.is_empty() { n.to_string() } else { s.to_string() }
}

pub fn run() {
    let core = match Core::new() {
        Ok(c) => c,
        Err(e) => {
            println!("{}", json!({"ev":"status","text":trf("Can't start the media server: {}", &[&e]),"busy":false,"error":true}));
            std::process::exit(1);
        }
    };
    let ui = Arc::new(Ui {
        core,
        devices: Mutex::new(vec![]),
        busy: AtomicBool::new(false),
        scanning: AtomicBool::new(false),
        volume: Mutex::new(None),
        out: Mutex::new(std::io::stdout()),
    });
    ui.send(json!({"ev":"tools","ffmpeg":media::find_tool("ffmpeg").is_some(),"ytdlp":media::find_tool("yt-dlp").is_some(),"helper":media::capture_helper().is_some()}));

    // Session ticker: push playback state twice a second while something is cast.
    {
        let ui = ui.clone();
        std::thread::spawn(move || {
            let mut last = Value::Null;
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let ev = ui.session_event();
                if ev != last {
                    ui.send(ev.clone());
                    last = ev;
                }
            }
        });
    }

    discover(&ui);
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(cmd) = serde_json::from_str::<Value>(&line) else { continue };
        handle(&ui, cmd);
    }
    // Window closed (stdin EOF): leave the TV clean.
    let _ = ui.core.stop();
}

fn discover(ui: &Arc<Ui>) {
    if ui.scanning.swap(true, Ordering::SeqCst) {
        return;
    }
    ui.send_devices();
    let ui = ui.clone();
    std::thread::spawn(move || {
        let found = crate::tv::discover(Duration::from_secs(4));
        let n = found.len();
        {
            let mut d = ui.devices.lock().unwrap();
            // Keep a TV we already knew if this round missed it (old TVs answer SSDP unreliably).
            // A Cast device found again keeps its old entry (and with it its open connection).
            let mut merged: Vec<Tv> = found.into_iter().map(|f| d.iter().find(|o| o.is_cast() && o.key() == f.key()).cloned().unwrap_or(f)).collect();
            for old in d.iter() {
                if !merged.iter().any(|x| x.key() == old.key()) {
                    merged.push(old.clone());
                }
            }
            *d = merged;
        }
        ui.scanning.store(false, Ordering::SeqCst);
        ui.send_devices();
        if n == 0 && ui.devices.lock().unwrap().is_empty() {
            ui.status(tr("No TV found. Make sure it is on and connected to the Mac (same network, cable or the Mac's hotspot)."), false);
        }
    });
}

fn job(ui: &Arc<Ui>, label: &str, f: impl FnOnce(&Ui) -> Result<String, String> + Send + 'static) {
    if ui.busy.swap(true, Ordering::SeqCst) {
        return;
    }
    ui.status(label, false);
    let ui = ui.clone();
    std::thread::spawn(move || {
        let r = f(&ui);
        ui.busy.store(false, Ordering::SeqCst);
        match r {
            Ok(m) => ui.status(m, false),
            Err(e) => ui.status(e, true),
        }
        ui.send(ui.session_event());
    });
}

fn device_for(ui: &Ui, key: &str) -> Option<Tv> {
    let d = ui.devices.lock().unwrap();
    d.iter().find(|d| d.key() == key).cloned().or_else(|| d.first().cloned())
}

fn handle(ui: &Arc<Ui>, cmd: Value) {
    let s = |k: &str| cmd[k].as_str().unwrap_or("").to_string();
    match cmd["cmd"].as_str().unwrap_or("") {
        "discover" => discover(ui),
        "add_device" => {
            let ip_text = s("ip");
            let Ok(ip) = ip_text.trim().parse::<std::net::Ipv4Addr>() else {
                ui.status(trf("“{}” is not a valid IP address (example: 192.168.1.20).", &[&ip_text]), true);
                return;
            };
            job(ui, &trf("Looking for a TV at {}…", &[&ip]), move |ui| {
                let d = match dlna::probe_ip(ip, Duration::from_secs(3)) {
                    Some(d) => {
                        dlna::remember(&d);
                        Tv::Dlna(d)
                    }
                    None => crate::cast::probe_ip(ip, Duration::from_secs(3))
                        .map(Tv::Cast)
                        .ok_or_else(|| trf("No TV answered at {}. Check the address and that the TV is on.", &[&ip]))?,
                };
                let name = clean_name(d.name());
                let key = d.key();
                {
                    let mut list = ui.devices.lock().unwrap();
                    list.retain(|x| x.key() != key && !(x.is_cast() && d.is_cast() && x.ip() == d.ip()));
                    list.insert(0, d.clone());
                }
                ui.send_devices();
                ui.send(json!({"ev":"selected","key":key}));
                Ok(trf("Added {}", &[&name]))
            });
        }
        "language" => crate::i18n::set_language(&s("lang")),
        "network" => {
            let ui = ui.clone();
            std::thread::spawn(move || ui.send(json!({"ev":"network","interfaces":dlna::interfaces_json()})));
        }
        "capture_list" => {
            let ui = ui.clone();
            std::thread::spawn(move || match media::capture_list() {
                Ok(l) => {
                    let displays: Vec<Value> =
                        l.displays.iter().map(|d| json!({"id":d.id,"name":d.name,"width":d.width,"height":d.height})).collect();
                    let windows: Vec<Value> = l
                        .windows
                        .iter()
                        .map(|w| json!({"id":w.id,"app":w.app,"title":w.title,"width":w.width,"height":w.height,"onScreen":w.on_screen}))
                        .collect();
                    ui.send(json!({"ev":"capture","displays":displays,"windows":windows}));
                }
                Err(e) => ui.send(json!({"ev":"capture","error":e})),
            });
        }
        "cast" => {
            let Some(dev) = device_for(ui, &s("device")) else {
                ui.status(tr("Choose a TV first."), true);
                return;
            };
            let src = cmd["source"].clone();
            let mac_audio = cmd["mac_audio"].as_bool().unwrap_or(true);
            let low_latency = cmd["low_latency"].as_bool().unwrap_or(true);
            let fps = cmd["fps"].as_u64().unwrap_or(30).clamp(10, 60) as u32;
            job(ui, &tr("Preparing…"), move |ui| {
                let convert = src["convert"].as_bool().unwrap_or(false);
                let target = if dev.is_cast() { Target::Cast } else { Target::Dlna };
                let m: Media = match src["type"].as_str().unwrap_or("") {
                    "file" => media::from_file_for(&PathBuf::from(src["path"].as_str().unwrap_or("")), convert, target)?,
                    "url" => media::from_url_for(src["url"].as_str().unwrap_or(""), convert, target)?,
                    "display" => {
                        let id = src["id"].as_u64().unwrap_or(0) as u32;
                        let crop = src["crop"].as_array().and_then(|a| {
                            let v: Vec<f32> = a.iter().filter_map(|x| x.as_f64()).map(|x| x as f32).collect();
                            (v.len() == 4).then(|| [v[0], v[1], v[2], v[3]])
                        });
                        let size = match (src["width"].as_u64(), src["height"].as_u64()) {
                            (Some(w), Some(h)) => Some((w as u32, h as u32)),
                            _ => None,
                        };
                        let title = if crop.is_some() { tr("Part of the Mac screen") } else { tr("Mac screen") };
                        media::capture(CaptureTarget::Display(id), title, mac_audio, fps, low_latency, crop, size)?
                    }
                    "window" => {
                        let id = src["id"].as_u64().unwrap_or(0) as u32;
                        let title = src["title"].as_str().unwrap_or("Window").to_string();
                        media::capture(CaptureTarget::Window(id), title, mac_audio, fps, low_latency, None, None)?
                    }
                    other => return Err(trf("Unknown source: {}", &[&other])),
                };
                let m = if dev.is_cast() { media::for_cast_live(m) } else { m };
                let title = m.title.clone();
                ui.status(trf("Sending “{}” to {}…", &[&title, &clean_name(dev.name())]), false);
                ui.core.cast(&dev, m, 0.0)?;
                ui.status(trf("Waiting for the TV to start “{}”…", &[&title]), false);
                if let Err(e) = ui.core.check_delivery() {
                    let _ = ui.core.stop();
                    return Err(e);
                }
                *ui.volume.lock().unwrap() = dev.volume();
                Ok(trf("Playing on {}", &[&clean_name(dev.name())]))
            });
        }
        "stop" => job(ui, &tr("Stopping…"), |ui| ui.core.stop().map(|_| tr("Stopped"))),
        "pause" | "resume" => {
            let pause = cmd["cmd"] == "pause";
            let dev = ui.core.session.lock().unwrap().as_ref().map(|s| s.device.clone());
            if let Some(dev) = dev {
                let ui2 = ui.clone();
                std::thread::spawn(move || {
                    let r = if pause { dev.pause() } else { dev.play() };
                    if let Err(e) = r {
                        ui2.status(e, true);
                    }
                });
            }
        }
        "seek" => {
            let t = cmd["secs"].as_f64().unwrap_or(0.0).max(0.0);
            job(ui, &trf("Jumping to {}…", &[&dlna::fmt_time(t)]), move |ui| ui.core.seek(t).map(|_| tr("Playing")));
        }
        "volume" => {
            let v = cmd["value"].as_u64().unwrap_or(0).min(100) as u32;
            *ui.volume.lock().unwrap() = Some(v);
            let dev = ui.core.session.lock().unwrap().as_ref().map(|s| s.device.clone());
            if let Some(dev) = dev {
                std::thread::spawn(move || {
                    let _ = dev.set_volume(v);
                });
            }
        }
        _ => {}
    }
}
