//! Casting session shared by the GUI and the CLI.

use crate::dlna;
use crate::media::Media;
use crate::tv::Tv;
use crate::server::Server;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone)]
pub struct Session {
    pub device: Tv,
    pub media: Arc<Media>,
    /// Start offset of a restarted conversion (TV reports position relative to it).
    pub offset: f64,
}

pub struct Core {
    pub server: Server,
    pub session: Mutex<Option<Session>>,
    pub status: Mutex<String>,
    pub tv: Mutex<dlna::Status>,
}

impl Core {
    pub fn new() -> std::io::Result<Arc<Core>> {
        let core = Arc::new(Core {
            server: Server::start()?,
            session: Mutex::new(None),
            status: Mutex::new(String::new()),
            tv: Mutex::new(dlna::Status::default()),
        });
        let c = core.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(1000));
            let s = c.session.lock().unwrap().clone();
            if let Some(s) = s {
                if let Ok(st) = s.device.status() {
                    *c.tv.lock().unwrap() = st;
                }
            }
        });
        Ok(core)
    }

    pub fn say(&self, s: impl Into<String>) {
        let s = s.into();
        eprintln!("{s}");
        *self.status.lock().unwrap() = s;
    }

    pub fn cast(&self, tv: &Tv, media: Media, offset: f64) -> Result<(), String> {
        crate::log::log(format!("cast „{}” ({}, {:?}) → {} {}", media.title, media.mime, media.source, tv.name(), tv.ip()));
        let host = dlna::local_ip_for(tv.ip()).ok_or_else(|| crate::i18n::tr("Can't find this Mac's address on the TV's network."))?;
        let dev = match tv {
            Tv::Dlna(d) => d,
            Tv::Cast(c) => {
                let m = self.server.set_media(media);
                if m.is_hls() {
                    self.server.start_hls(&m)?;
                }
                let url = self.server.url_for(&m, host);
                // Register the session first so a failed LOAD can still be stopped / cleaned up.
                *self.session.lock().unwrap() = Some(Session { device: tv.clone(), media: m.clone(), offset });
                *self.tv.lock().unwrap() = dlna::Status { state: "TRANSITIONING".into(), position: Some(0.0), duration: m.duration };
                c.load(&url, &m.mime, &m.title, m.kind, m.is_live())?;
                return Ok(());
            }
        };
        let m = self.server.set_media(media);
        let url = self.server.url_for(&m, host);
        let _ = dev.stop();
        std::thread::sleep(Duration::from_millis(300));
        let meta = dlna::didl(&m.title, &url, &m.protocol_info(), m.upnp_class());
        crate::log::log(format!("SetAVTransportURI {url}"));
        if let Err(e) = dev.set_uri(&url, &meta) {
            crate::log::log(format!("  refuzat cu metadata: {e}"));
            // A few renderers reject metadata they don't like; retry bare.
            dev.set_uri(&url, "").map_err(|_| e)?;
        }
        std::thread::sleep(Duration::from_millis(500));
        if let Err(e) = dev.play() {
            // Some TVs start on their own after SetAVTransportURI.
            let st = dev.status().map(|s| s.state).unwrap_or_default();
            if st != "PLAYING" && st != "TRANSITIONING" {
                return Err(e);
            }
        }
        *self.tv.lock().unwrap() = dlna::Status { state: "TRANSITIONING".into(), position: Some(0.0), duration: m.duration };
        *self.session.lock().unwrap() = Some(Session { device: tv.clone(), media: m, offset });
        Ok(())
    }

    /// After a cast: make sure the TV really pulled the media from the Mac and that ffmpeg is running.
    pub fn check_delivery(&self) -> Result<(), String> {
        let Some(s) = self.session.lock().unwrap().clone() else { return Ok(()) };
        let id = s.media.id;
        let start = std::time::Instant::now();
        while !self.server.was_requested(id) {
            if start.elapsed() > Duration::from_secs(12) {
                crate::log::log(format!("TV-ul nu a cerut media {id} în 12 s"));
                let st = s.device.status().map(|x| x.state).unwrap_or_default();
                if st == "PLAYING" {
                    return Ok(()); // some TVs buffer from an earlier connection
                }
                if s.device.is_cast() {
                    return Err(crate::i18n::trf(
                        "The Cast device got the command but could not fetch the video from the Mac (port {}). Check that the macOS firewall allows incoming connections for TV Cast and that the Cast device is on the same network.",
                        &[&self.server.port],
                    ));
                }
                return Err(crate::i18n::trf(
                    "The TV got the command but could not fetch the video from the Mac (port {}). Most likely the macOS firewall blocks TV Cast: System Settings → Network → Firewall → Options → TV Cast → “Allow incoming connections”. Then try again.",
                    &[&self.server.port],
                ));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        {
            // Give the server / ffmpeg a moment, then look for an early failure.
            let waits = if s.media.is_stream() { 40 } else { 16 };
            for _ in 0..waits {
                std::thread::sleep(Duration::from_millis(250));
                if let Some(e) = self.server.ffmpeg_error() {
                    return Err(e);
                }
                if self.server.bytes_sent() > 0 || self.server.streaming_bytes() > 0 {
                    return Ok(());
                }
            }
            if s.media.is_stream() {
                crate::log::log("ffmpeg nu a trimis nimic în 10 s");
                return Err(match &s.media.source {
                    crate::media::Source::Screen { audio_index: Some(_), .. } => {
                        crate::i18n::tr("The capture does not start: ffmpeg sends nothing. Try turning the Mac sound off, or check the Screen Recording / Microphone permissions for TV Cast.")
                    }
                    crate::media::Source::Capture { target: crate::media::CaptureTarget::Window(_), .. } => format!(
                        "{} {}",
                        crate::i18n::tr("The window capture does not start. The window must be open on the current desktop (not minimized)."),
                        crate::media::screen_permission_hint()
                    ),
                    crate::media::Source::Capture { mac_audio: true, .. } => format!(
                        "{} {}",
                        crate::i18n::tr("The capture does not start. Try turning the Mac sound off, then check the permission."),
                        crate::media::screen_permission_hint()
                    ),
                    crate::media::Source::Capture { .. } => format!("{} {}", crate::i18n::tr("The capture does not start."), crate::media::screen_permission_hint()),
                    _ => crate::i18n::tr("ffmpeg sends nothing to the TV (see the log)."),
                });
            }
        }
        Ok(())
    }

    /// Seek natively for files, or restart the conversion from `secs` for streams.
    pub fn seek(&self, secs: f64) -> Result<(), String> {
        let s = self.session.lock().unwrap().clone().ok_or_else(|| crate::i18n::tr("Nothing is playing."))?;
        if s.media.is_stream() {
            let m = s.media.restarted_at(secs);
            self.cast(&s.device, m, secs)
        } else {
            s.device.seek(secs)
        }
    }

    pub fn stop(&self) -> Result<(), String> {
        let s = self.session.lock().unwrap().take();
        let r = match &s {
            Some(s) => s.device.stop(),
            None => Ok(()),
        };
        self.server.clear();
        *self.tv.lock().unwrap() = dlna::Status::default();
        r
    }

    /// (position, duration) as the user should see them.
    pub fn progress(&self) -> (f64, Option<f64>) {
        let s = self.session.lock().unwrap().clone();
        let tv = self.tv.lock().unwrap().clone();
        match s {
            Some(s) => {
                let pos = tv.position.unwrap_or(0.0) + s.offset;
                (pos, s.media.duration.or(tv.duration))
            }
            None => (0.0, None),
        }
    }
}
