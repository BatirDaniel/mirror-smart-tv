mod i18n;
mod log;
mod session;
mod cast;
mod dlna;
mod gui;
mod media;
mod server;
mod tv;
mod uiserver;

use std::path::Path;
use std::time::Duration;

fn usage() {
    eprintln!(
        "TV Cast — send videos, web links and your Mac screen to a TV (DLNA/UPnP and Google Cast)\n\n\
         tvcast                         open the app\n\
         tvcast discover                list the TVs on the network\n\
         tvcast windows                 list the screens and windows that can be sent\n\
         tvcast stop                    stop playback on the TV\n\
         tvcast cast [options] <what>   <what> = file | https://link | screen\n\
           --device <name|IP>           choose the TV (default: the first one found)\n\
           --device cast:IP[:port]      a Chromecast / Google TV at a known address (no search)\n\
           --convert                    always convert with ffmpeg\n\
           --window <id>                send a single window (id from `tvcast windows`)\n\
           --display <id>               (screen) another display than the main one\n\
           --mac-audio                  (screen/window) also send the Mac's sound\n\
           --audio <name>               (screen) an AVFoundation audio device, e.g. BlackHole (legacy mode)\n\
           --crop x,y,width,height      (screen) only an area, in display points\n\
           --fps <n>                    frames per second (default 30)\n\
           --hq                         1920×1080 (default 1280×720, low latency)\n\
           --measure                    print the approximate delay on the TV every 2 s"
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with("-psn_")).collect();
    match args.first().map(String::as_str) {
        None => gui::run(),
        Some("ui-server") => uiserver::run(),
        Some("discover") => {
            let devs = tv::discover(Duration::from_secs(4));
            if devs.is_empty() {
                println!("Niciun TV găsit. Verifică dacă TV-ul e pornit și în aceeași rețea Wi-Fi.");
            }
            for (i, d) in devs.iter().enumerate() {
                let kind = if d.is_cast() { "Google Cast" } else { "DLNA" };
                println!("[{i}] {}  {}  {} — {kind}", d.name(), d.ip(), d.model());
            }
        }
        Some("windows") => match media::capture_list() {
            Ok(l) => {
                println!("Ecrane:");
                for d in &l.displays {
                    println!("  {:>6}  {}  {}×{} puncte", d.id, d.name, d.width, d.height);
                }
                println!("Ferestre:");
                for w in &l.windows {
                    println!("  {:>6}  {}{}  ({}×{})", w.id, w.label(70), if w.on_screen { "" } else { "  (alt desktop)" }, w.width, w.height);
                }
            }
            Err(e) => {
                eprintln!("Eroare: {e}");
                std::process::exit(1);
            }
        },
        Some("cast") => {
            if let Err(e) = cli_cast(&args[1..]) {
                eprintln!("Eroare: {e}");
                std::process::exit(1);
            }
        }
        Some("capture-test") => {
            if let Err(e) = capture_test(&args[1..]) {
                eprintln!("Eroare: {e}");
                std::process::exit(1);
            }
        }
        Some("serve-test") => {
            if let Err(e) = serve_test(&args[1..]) {
                eprintln!("Eroare: {e}");
                std::process::exit(1);
            }
        }
        Some("stop") => {
            let devs = tv::discover(Duration::from_secs(4));
            if devs.is_empty() {
                eprintln!("Eroare: niciun TV găsit. Verifică dacă TV-ul e pornit și în aceeași rețea Wi-Fi.");
                std::process::exit(1);
            }
            for d in devs {
                match d.stop() {
                    Ok(()) => println!("⏹ {} oprit", d.name()),
                    Err(e) => eprintln!("{}: {e}", d.name()),
                }
            }
        }
        Some("-h" | "--help" | "help") => usage(),
        Some(p) if Path::new(p).exists() => gui::run(),
        _ => {
            usage();
            std::process::exit(2);
        }
    }
}

#[derive(Default)]
struct Opts {
    device: Option<String>,
    convert: bool,
    audio: Option<String>,
    crop: Option<String>,
    window: Option<u32>,
    display: Option<u32>,
    mac_audio: bool,
    fps: u32,
    hq: bool,
    measure: bool,
    what: Option<String>,
}

fn parse_opts(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts { fps: 30, ..Default::default() };
    let mut it = args.iter();
    let num = |v: Option<&String>, name: &str| v.and_then(|x| x.parse::<u32>().ok()).ok_or(format!("{name} cere un număr"));
    while let Some(a) = it.next() {
        match a.as_str() {
            "--device" => o.device = it.next().cloned(),
            "--convert" => o.convert = true,
            "--audio" => o.audio = it.next().cloned(),
            "--crop" => o.crop = it.next().cloned(),
            "--window" => o.window = Some(num(it.next(), "--window")?),
            "--display" => o.display = Some(num(it.next(), "--display")?),
            "--fps" => o.fps = num(it.next(), "--fps")?.clamp(1, 60),
            "--mac-audio" => o.mac_audio = true,
            "--hq" => o.hq = true,
            "--measure" => o.measure = true,
            _ => o.what = Some(a.clone()),
        }
    }
    if o.window.is_some() || o.display.is_some() {
        o.what.get_or_insert_with(|| "screen".into());
    }
    Ok(o)
}

/// Screen / window media: the ScreenCaptureKit helper when available, else avfoundation.
fn screen_media(o: &Opts, strict: bool) -> Result<media::Media, String> {
    let use_helper = media::capture_helper().is_some() && o.audio.is_none();
    if !use_helper {
        if o.window.is_some() {
            return Err("pentru o fereastră e nevoie de tvcast-capture (și fără --audio)".into());
        }
        let caps = media::capture_devices();
        let scr = caps.screens.first().ok_or("nu găsesc niciun ecran de capturat")?;
        let crop = o.crop.as_deref().and_then(media::Crop::parse);
        return media::screen(&scr.0, o.audio.as_deref(), o.fps, crop);
    }
    let list = media::capture_list()?;
    if let Some(wid) = o.window {
        let title = match list.windows.iter().find(|w| w.id == wid) {
            Some(w) => {
                if !w.on_screen {
                    eprintln!("Atenție: fereastra e pe alt desktop / minimizată; TV-ul poate primi imagine neagră.");
                }
                w.label(60)
            }
            // capture-test may target a missing window on purpose (tests the helper exiting).
            None if !strict => format!("fereastra {wid}"),
            None => return Err(format!("fereastra {wid} nu există (vezi „tvcast windows”)")),
        };
        return media::capture(media::CaptureTarget::Window(wid), title, o.mac_audio, o.fps, !o.hq, None, None);
    }
    let d = match o.display {
        Some(id) => list.displays.iter().find(|d| d.id == id).ok_or(format!("ecranul {id} nu există (vezi „tvcast windows”)"))?,
        None => list.displays.first().ok_or("nu găsesc niciun ecran")?,
    };
    // --crop in display points → normalized rectangle.
    let crop_norm = o.crop.as_deref().and_then(media::Crop::parse).map(|c| {
        let (w, h) = (d.width.max(1) as f32, d.height.max(1) as f32);
        [c.x as f32 / w, c.y as f32 / h, c.w as f32 / w, c.h as f32 / h]
    });
    let title = if crop_norm.is_some() { "Zonă din ecranul Mac-ului".to_string() } else { format!("Ecranul Mac-ului ({})", d.name) };
    media::capture(media::CaptureTarget::Display(d.id), title, o.mac_audio, o.fps, !o.hq, crop_norm, Some((d.width, d.height)))
}

fn cli_cast(args: &[String]) -> Result<(), String> {
    let o = parse_opts(args)?;
    let what = o.what.clone().ok_or("lipsește ce trimit (fișier, link sau screen)")?;
    // `--device cast:IP[:port]` talks to a Cast device directly (no mDNS needed).
    let direct = o.device.as_deref().and_then(|q| q.strip_prefix("cast:")).and_then(|a| {
        let (ip, port) = a.split_once(':').map(|(i, p)| (i, p.parse::<u16>().ok())).unwrap_or((a, Some(8009)));
        Some(tv::Tv::Cast(cast::Device::new(format!("Google Cast {ip}"), "Google Cast".into(), ip.parse().ok()?, port?, format!("ip:{a}"))))
    });
    let dev = match direct {
        Some(d) => d,
        None => {
            let devs = tv::discover(Duration::from_secs(4));
            match &o.device {
                Some(q) => devs.iter().find(|d| d.ip().to_string() == *q || d.name().to_lowercase().contains(&q.to_lowercase())),
                None => devs.first(),
            }
            .ok_or("niciun TV găsit")?
            .clone()
        }
    };
    let target = if dev.is_cast() { media::Target::Cast } else { media::Target::Dlna };
    let m = if what == "screen" {
        screen_media(&o, true)?
    } else if what.starts_with("http") {
        media::from_url_for(&what, o.convert, target)?
    } else {
        media::from_file_for(Path::new(&what), o.convert, target)?
    };
    let m = if dev.is_cast() { media::for_cast_live(m) } else { m };
    println!("→ {} pe {} ({:?}, {}, stream={})", m.title, dev.name(), m.kind, m.mime, m.is_stream());
    let core = session::Core::new().map_err(|e| e.to_string())?;
    core.cast(&dev, m, 0.0)?;
    println!("Rulează. Ctrl-C ca să oprești.");
    if o.measure {
        return measure(&core, &dev);
    }
    let mut seen_playing = false;
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let st = core.tv.lock().unwrap().clone();
        let (pos, dur) = core.progress();
        println!("{}  {} / {}", st.state, dlna::fmt_time(pos), dur.map(dlna::fmt_time).unwrap_or("--".into()));
        if st.state == "PLAYING" {
            seen_playing = true;
        }
        if seen_playing && (st.state == "STOPPED" || st.state == "NO_MEDIA_PRESENT") {
            println!("Gata.");
            return Ok(());
        }
        if let Some(e) = core.server.ffmpeg_error() {
            return Err(e);
        }
    }
}

/// Every 2 s: (seconds since the first byte of the current stream) − (TV RelTime) ≈ latency
/// (includes the TV's startup / prebuffer time; RelTime has 1 s resolution).
fn measure(core: &session::Core, dev: &tv::Tv) -> Result<(), String> {
    let mut bytes_at_play: Option<(u64, f64)> = None;
    let mut seen_playing = false;
    let mut tick = 0u32;
    let mut lags: Vec<f64> = vec![];
    loop {
        std::thread::sleep(Duration::from_millis(500));
        tick += 1;
        let st = dev.status().unwrap_or_default();
        let clock = core.server.stream_clock();
        if st.state == "PLAYING" {
            seen_playing = true;
            if bytes_at_play.is_none() {
                if let Some((t0, b)) = clock {
                    bytes_at_play = Some((b, t0.elapsed().as_secs_f64()));
                    let msg = format!("[măsurare] TV-ul a raportat PLAYING după {:.1} s și {} KB trimiși", t0.elapsed().as_secs_f64(), b / 1024);
                    println!("{msg}");
                    log::log(msg);
                }
            }
        }
        if tick % 4 == 0 {
            if let Some((t0, b)) = clock {
                let since = t0.elapsed().as_secs_f64();
                let line = match st.position {
                    Some(rel) if seen_playing => {
                        let lag = since - rel;
                        lags.push(lag);
                        let recent = &lags[lags.len().saturating_sub(10)..];
                        let avg = recent.iter().sum::<f64>() / recent.len() as f64;
                        format!(
                            "[măsurare] {} întârziere≈{lag:.1} s (medie {avg:.1} s) · de la primul octet {since:.1} s · TV RelTime {} · {} KB ({:.1} Mbit/s) · până la PLAYING: {}",
                            st.state,
                            dlna::fmt_time(rel),
                            b / 1024,
                            b as f64 * 8.0 / since.max(0.1) / 1e6,
                            bytes_at_play.map(|(bb, t)| format!("{} KB în {t:.1} s", bb / 1024)).unwrap_or("-".into())
                        )
                    }
                    _ => format!("[măsurare] {} · de la primul octet {since:.1} s · {} KB · TV RelTime indisponibil", st.state, b / 1024),
                };
                println!("{line}");
                log::log(line);
            } else {
                println!("[măsurare] {} · TV-ul nu a primit încă date", st.state);
            }
        }
        if seen_playing && (st.state == "STOPPED" || st.state == "NO_MEDIA_PRESENT") {
            println!("Gata.");
            return Ok(());
        }
        if let Some(e) = core.server.ffmpeg_error() {
            return Err(e);
        }
    }
}

/// Hidden: run exactly the helper | ffmpeg setup the server uses, for 5 s, into a file.
fn capture_test(args: &[String]) -> Result<(), String> {
    let mut o = parse_opts(args)?;
    let out_path = o.what.take().filter(|w| w != "screen").ok_or("folosire: tvcast capture-test (--window <id> | --display <id>) [--mac-audio] [--hq] [--crop x,y,w,h] <out.ts>")?;
    if o.window.is_none() && o.display.is_none() {
        return Err("lipsește --window <id> sau --display <id>".into());
    }
    let m = screen_media(&o, false)?;
    let fifo_label = o.mac_audio.then(|| Path::new("<FIFO>"));
    println!("helper: {}", m.helper_args(fifo_label).join(" "));
    println!("ffmpeg: {}", m.ffmpeg_args(fifo_label).join(" "));
    let mut p = server::Pipeline::spawn(&m).map_err(|e| e.to_string())?;
    let mut stdout = p.ffmpeg.stdout.take().unwrap();
    let path = out_path.clone();
    let writer = std::thread::spawn(move || -> std::io::Result<u64> {
        let mut f = std::fs::File::create(path)?;
        std::io::copy(&mut stdout, &mut f)
    });
    let t0 = std::time::Instant::now();
    while t0.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(100));
        if p.reap() {
            println!("un proces s-a oprit singur după {:.1} s (cod helper {:?})", t0.elapsed().as_secs_f64(), p.helper_code);
            break;
        }
    }
    // Let ffmpeg finish the file cleanly: SIGINT, then the Pipeline drop kills what is left.
    let _ = std::process::Command::new("/bin/kill").args(["-INT", &p.ffmpeg.id().to_string()]).status();
    let t1 = std::time::Instant::now();
    while t1.elapsed() < Duration::from_secs(3) && !matches!(p.ffmpeg.try_wait(), Ok(Some(_))) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let fifo = p.fifo.clone();
    drop(p);
    let n = writer.join().map_err(|_| "writer panic")?.map_err(|e| e.to_string())?;
    println!("scris {} KB în {out_path} ({:.1} s)", n / 1024, t0.elapsed().as_secs_f64());
    if let Some(f) = fifo {
        println!("FIFO șters: {}", !f.exists());
    }
    Ok(())
}

/// Hidden: serve a capture on the local HTTP server (no TV) for `secs` seconds, then clear().
fn serve_test(args: &[String]) -> Result<(), String> {
    let o = parse_opts(args)?;
    let m = screen_media(&o, false)?;
    let server = server::Server::start().map_err(|e| e.to_string())?;
    let m = server.set_media(m);
    println!("URL {}", server.url_for(&m, std::net::Ipv4Addr::LOCALHOST));
    for _ in 0..15 {
        std::thread::sleep(Duration::from_secs(1));
        let c = server.stream_clock().map(|(t, b)| format!("{:.1} s, {} KB", t.elapsed().as_secs_f64(), b / 1024));
        println!("stream_clock {:?} · eroare {:?}", c, server.ffmpeg_error());
    }
    server.clear();
    std::thread::sleep(Duration::from_millis(500));
    println!("clear() gata");
    Ok(())
}
