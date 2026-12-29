//! Tiny HTTP server the TV pulls media from (Range for files, live pipe for ffmpeg streams).

use crate::log::log;
use crate::media::{find_tool, Media, Source};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A running live encoder: ffmpeg, plus the capture helper feeding its stdin (and the FIFO
/// carrying Mac audio). Dropping it kills both processes and removes the FIFO.
pub struct Pipeline {
    pub ffmpeg: Child,
    pub helper: Option<Child>,
    pub fifo: Option<PathBuf>,
    /// stderr lines of ffmpeg and of the helper (also written to the log).
    pub errors: Arc<Mutex<Vec<String>>>,
    /// Exit code of the helper if it ended on its own (2 = no permission, 3 = window gone).
    pub helper_code: Option<i32>,
    /// HLS output folder (removed with the pipeline).
    pub hls_dir: Option<PathBuf>,
    stderr_threads: Vec<std::thread::JoinHandle<()>>,
}

static NEXT_FIFO: AtomicU64 = AtomicU64::new(1);

fn log_lines(r: impl Read + Send + 'static, tag: &'static str, sink: Arc<Mutex<Vec<String>>>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        for l in BufReader::new(r).lines().map_while(Result::ok) {
            if l.contains("not linked into application") {
                continue;
            }
            log(format!("[{tag}] {l}"));
            sink.lock().unwrap().push(l);
        }
    })
}

impl Pipeline {
    /// Start the processes for a streamed media; ffmpeg's MPEG-TS / MP3 comes out of `ffmpeg.stdout`.
    pub fn spawn(media: &Media) -> std::io::Result<Pipeline> {
        let ff = find_tool("ffmpeg").ok_or_else(|| std::io::Error::other("ffmpeg missing"))?;
        // HLS: ffmpeg writes playlist + segments into a fresh folder; stdout is unused.
        let hls_dir = if media.is_hls() {
            let d = media.hls_dir();
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d)?;
            Some(d)
        } else {
            None
        };
        let out = || if hls_dir.is_some() { Stdio::null() } else { Stdio::piped() };
        let errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let mut threads = vec![];
        let Source::Capture { mac_audio, .. } = &media.source else {
            let args = media.ffmpeg_args(None);
            if media.is_live() {
                log(format!("  ffmpeg {}", args.join(" ")));
            }
            let mut ffmpeg = Command::new(ff).args(args).stdin(Stdio::null()).stdout(out()).stderr(Stdio::piped()).spawn()?;
            threads.push(log_lines(ffmpeg.stderr.take().unwrap(), "ffmpeg", errors.clone()));
            return Ok(Pipeline { ffmpeg, helper: None, fifo: None, errors, helper_code: None, hls_dir, stderr_threads: threads });
        };
        let helper_bin = crate::media::capture_helper().ok_or_else(|| std::io::Error::other("tvcast-capture missing"))?;
        let fifo = if *mac_audio {
            let p = std::env::temp_dir().join(format!("tvcast-audio-{}-{}.f32", std::process::id(), NEXT_FIFO.fetch_add(1, Ordering::Relaxed)));
            let _ = std::fs::remove_file(&p);
            let st = Command::new("/usr/bin/mkfifo").arg(&p).status()?;
            if !st.success() {
                return Err(std::io::Error::other("mkfifo failed"));
            }
            Some(p)
        } else {
            None
        };
        let helper_args = media.helper_args(fifo.as_deref());
        log(format!("  pornesc tvcast-capture {}", helper_args.join(" ")));
        let mut helper = match Command::new(helper_bin).args(&helper_args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
            Ok(h) => h,
            Err(e) => {
                if let Some(f) = &fifo {
                    let _ = std::fs::remove_file(f);
                }
                return Err(e);
            }
        };
        threads.push(log_lines(helper.stderr.take().unwrap(), "captură", errors.clone()));
        let frames = Stdio::from(helper.stdout.take().unwrap());
        // The Command (and with it our copy of the pipe) is dropped right after spawn, so the
        // helper gets EPIPE as soon as ffmpeg goes away.
        let ff_args = media.ffmpeg_args(fifo.as_deref());
        log(format!("  ffmpeg {}", ff_args.join(" ")));
        let ffmpeg = Command::new(ff).args(ff_args).stdin(frames).stdout(out()).stderr(Stdio::piped()).spawn();
        let mut ffmpeg = match ffmpeg {
            Ok(f) => f,
            Err(e) => {
                let _ = helper.kill();
                let _ = helper.wait();
                if let Some(f) = &fifo {
                    let _ = std::fs::remove_file(f);
                }
                return Err(e);
            }
        };
        threads.push(log_lines(ffmpeg.stderr.take().unwrap(), "ffmpeg", errors.clone()));
        Ok(Pipeline { ffmpeg, helper: Some(helper), fifo, errors, helper_code: None, hls_dir, stderr_threads: threads })
    }

    /// If one process ended on its own, stop the other one (e.g. ffmpeg would otherwise wait
    /// forever on the audio FIFO when the helper dies). Returns true once something ended.
    pub fn reap(&mut self) -> bool {
        if let Some(h) = self.helper.as_mut() {
            if let Ok(Some(st)) = h.try_wait() {
                self.helper_code = st.code();
                log(format!("  tvcast-capture s-a oprit ({st})"));
                let _ = self.ffmpeg.kill();
                return true;
            }
        }
        if let Ok(Some(_)) = self.ffmpeg.try_wait() {
            if let Some(h) = self.helper.as_mut() {
                let _ = h.kill();
            }
            return true;
        }
        false
    }

    fn take_threads(&mut self) -> Vec<std::thread::JoinHandle<()>> {
        std::mem::take(&mut self.stderr_threads)
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        let _ = self.ffmpeg.kill();
        let _ = self.ffmpeg.wait();
        if let Some(h) = self.helper.as_mut() {
            let _ = h.kill();
            let _ = h.wait();
        }
        if let Some(f) = self.fifo.take() {
            let _ = std::fs::remove_file(f);
        }
        if let Some(d) = self.hls_dir.take() {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

#[derive(Default)]
struct Shared {
    current: Option<Arc<Media>>,
    /// The one live encoder (token, pipeline): the newest request wins.
    child: Option<(u64, Pipeline)>,
    /// Media ids the TV has requested at least once.
    hits: Vec<u64>,
    /// Bytes sent for the current media.
    sent: u64,
    /// Last ffmpeg failure for the current media.
    ffmpeg_error: Option<String>,
    /// When the first byte of the newest stream connection went to the TV.
    stream_start: Option<Instant>,
}

#[derive(Clone)]
pub struct Server {
    pub port: u16,
    shared: Arc<Mutex<Shared>>,
    /// Bytes streamed so far for the current media (updated while streaming).
    live: Arc<AtomicU64>,
    /// Bytes of the newest stream connection only.
    conn_bytes: Arc<AtomicU64>,
    /// Serializes HLS encoder starts (two at once for one media would share, then delete, its folder).
    hls_lock: Arc<Mutex<()>>,
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

/// A live stream whose TV has not taken a single byte for this long is dropped.
// Long enough for a user pause on the TV (the DLNA flags allow the TV to stall reading);
// a vanished TV is also caught by TCP keepalive.
const LIVE_WRITE_TIMEOUT: Duration = Duration::from_secs(45);

impl Server {
    pub fn start() -> std::io::Result<Server> {
        let listener = TcpListener::bind(("0.0.0.0", 0))?;
        let port = listener.local_addr()?.port();
        let server = Server { port, shared: Arc::new(Mutex::new(Shared::default())), live: Arc::new(Default::default()), conn_bytes: Arc::new(Default::default()), hls_lock: Arc::new(Mutex::new(())) };
        let s2 = server.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let s = s2.clone();
                std::thread::spawn(move || {
                    let _ = s.handle(conn);
                });
            }
        });
        Ok(server)
    }

    pub fn set_media(&self, m: Media) -> Arc<Media> {
        let m = Arc::new(m);
        let old = {
            let mut sh = self.shared.lock().unwrap();
            sh.current = Some(m.clone());
            sh.sent = 0;
            sh.ffmpeg_error = None;
            sh.stream_start = None;
            self.live.store(0, Ordering::Relaxed);
            self.conn_bytes.store(0, Ordering::Relaxed);
            sh.child.take()
        };
        drop(old); // kills ffmpeg + helper, removes the FIFO
        m
    }

    fn hls_running(&self, media: &Media) -> bool {
        matches!(&self.shared.lock().unwrap().child, Some((_, p)) if p.hls_dir.as_deref() == Some(media.hls_dir().as_path()))
    }

    pub fn was_requested(&self, id: u64) -> bool {
        self.shared.lock().unwrap().hits.contains(&id)
    }

    pub fn streaming_bytes(&self) -> u64 {
        self.live.load(Ordering::Relaxed)
    }

    pub fn bytes_sent(&self) -> u64 {
        self.shared.lock().unwrap().sent
    }

    pub fn ffmpeg_error(&self) -> Option<String> {
        self.shared.lock().unwrap().ffmpeg_error.clone()
    }

    /// (time the first byte of the newest stream connection was sent, bytes sent on it since).
    pub fn stream_clock(&self) -> Option<(Instant, u64)> {
        let st = self.shared.lock().unwrap().stream_start?;
        Some((st, self.conn_bytes.load(Ordering::Relaxed)))
    }

    pub fn clear(&self) {
        let old = {
            let mut sh = self.shared.lock().unwrap();
            sh.current = None;
            sh.stream_start = None;
            sh.child.take()
        };
        drop(old);
    }

    pub fn url_for(&self, m: &Media, host: Ipv4Addr) -> String {
        if m.is_hls() {
            return format!("http://{host}:{}/media/{}/index.m3u8", self.port, m.id);
        }
        format!("http://{host}:{}/media/{}{}", self.port, m.id, m.ext())
    }

    /// Start the HLS encoder for the current media (if it is not running yet) and wait until
    /// the playlist lists enough segments for the TV to start: 2 for live, 1 for conversions.
    pub fn start_hls(&self, media: &Arc<Media>) -> Result<(), String> {
        let guard = self.hls_lock.lock().unwrap();
        if !self.hls_running(media) {
            let pipe = Pipeline::spawn(media).map_err(|e| crate::i18n::trf("Could not start the conversion / capture: {}", &[&e]))?;
            let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
            let old = {
                let mut sh = self.shared.lock().unwrap();
                if sh.current.as_ref().map(|m| m.id) != Some(media.id) {
                    return Err(crate::i18n::tr("Stopped"));
                }
                sh.stream_start = None;
                self.conn_bytes.store(0, Ordering::Relaxed);
                sh.child.replace((token, pipe))
            };
            drop(old);
            log(format!("  pornesc ffmpeg HLS pentru media {} în {}", media.id, media.hls_dir().display()));
            // Watch the processes: an early exit becomes the error shown to the user.
            let shared = self.shared.clone();
            let m = media.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_millis(250));
                let mut sh = shared.lock().unwrap();
                let Some((t, p)) = sh.child.as_mut() else { break };
                if *t != token {
                    break;
                }
                if !p.reap() {
                    continue;
                }
                let ok = matches!(p.ffmpeg.try_wait(), Ok(Some(st)) if st.success()) && p.helper_code.is_none();
                if !ok {
                    let last = p.errors.lock().unwrap().last().cloned().unwrap_or_else(|| "ffmpeg".into());
                    let msg = match (&m.source, p.helper_code) {
                        (Source::Capture { .. }, Some(2)) => crate::media::screen_permission_hint(),
                        (Source::Capture { .. }, Some(3)) => crate::media::window_gone_hint(),
                        (Source::Capture { .. }, _) => crate::i18n::trf("The capture did not start ({})", &[&last]),
                        _ => last,
                    };
                    log(format!("  HLS media {} s-a oprit: {msg}", m.id));
                    sh.ffmpeg_error = Some(msg);
                }
                // A finished conversion keeps its segments: leave the pipeline (and folder) in place.
                break;
            });
        }
        drop(guard);
        let need = if media.is_live() { 2 } else { 1 };
        let playlist = media.hls_dir().join("index.m3u8");
        let t0 = Instant::now();
        loop {
            let n = std::fs::read_to_string(&playlist).map(|t| t.lines().filter(|l| l.starts_with("#EXTINF")).count()).unwrap_or(0);
            let ended = std::fs::read_to_string(&playlist).map(|t| t.contains("#EXT-X-ENDLIST")).unwrap_or(false);
            if n >= need || (n > 0 && ended) {
                log(format!("  HLS gata după {:.1} s ({n} segmente)", t0.elapsed().as_secs_f64()));
                return Ok(());
            }
            if let Some(e) = self.ffmpeg_error() {
                return Err(e);
            }
            if t0.elapsed() > Duration::from_secs(20) {
                return Err(crate::i18n::tr("ffmpeg sends nothing to the TV (see the log)."));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Playlist / segment of the current HLS media, from its folder.
    fn serve_hls(&self, conn: &mut TcpStream, media: &Media, rest: &str, head: bool, cors: &str) -> std::io::Result<()> {
        let name = rest.split(['?', '#']).next().unwrap_or("");
        let ok_name = !name.is_empty() && !name.contains('/') && !name.contains("..") && (name.ends_with(".m3u8") || name.ends_with(".ts"));
        let path = media.hls_dir().join(name);
        let data = if ok_name { std::fs::read(&path).ok() } else { None };
        let Some(data) = data else {
            log(format!("  404 HLS {name}"));
            conn.write_all(format!("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n{cors}Connection: close\r\n\r\n").as_bytes())?;
            return Ok(());
        };
        let mime = if name.ends_with(".m3u8") { crate::media::HLS_MIME } else { "video/mp2t" };
        let h = format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\n{cors}Connection: close\r\n\r\n", data.len());
        conn.write_all(h.as_bytes())?;
        if head {
            return Ok(());
        }
        conn.write_all(&data)?;
        if name.ends_with(".ts") {
            // Age of the segment file when the TV took it: with the segment length, how far the
            // TV's newest picture is behind the screen at best.
            let age = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            log(format!("  HLS {name} {} KB, vârstă {} ms", data.len() / 1024, age.map(|a| a.as_millis().to_string()).unwrap_or("?".into())));
            let n = data.len() as u64;
            let mut sh = self.shared.lock().unwrap();
            if sh.stream_start.is_none() {
                sh.stream_start = Some(Instant::now());
            }
            sh.sent += n;
            self.live.fetch_add(n, Ordering::Relaxed);
            self.conn_bytes.fetch_add(n, Ordering::Relaxed);
        }
        Ok(())
    }

    fn handle(&self, mut conn: TcpStream) -> std::io::Result<()> {
        conn.set_read_timeout(Some(Duration::from_secs(15)))?;
        let mut reader = BufReader::new(conn.try_clone()?);
        let mut request_line = String::new();
        reader.read_line(&mut request_line)?;
        let mut range: Option<String> = None;
        let mut real_time_info = false;
        // Google Cast players fetch HLS through the browser engine: they need CORS headers.
        let mut origin = false;
        let mut acr_headers: Option<String> = None;
        loop {
            let mut l = String::new();
            if reader.read_line(&mut l)? == 0 || l == "\r\n" || l == "\n" {
                break;
            }
            if let Some((k, v)) = l.split_once(':') {
                if k.trim().eq_ignore_ascii_case("range") {
                    range = Some(v.trim().to_string());
                } else if k.trim().eq_ignore_ascii_case("realTimeInfo.dlna.org") {
                    real_time_info = true;
                } else if k.trim().eq_ignore_ascii_case("origin") {
                    origin = true;
                } else if k.trim().eq_ignore_ascii_case("access-control-request-headers") {
                    acr_headers = Some(v.trim().to_string());
                }
            }
        }
        conn.set_read_timeout(None)?;
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let head = method == "HEAD";
        let peer = conn.peer_addr().map(|a| a.ip().to_string()).unwrap_or_default();
        log(format!("TV {peer} → {method} {path} range={}", range.as_deref().unwrap_or("-")));
        let cors = if origin { "Access-Control-Allow-Origin: *\r\nAccess-Control-Expose-Headers: Content-Length, Content-Range\r\n".to_string() } else { String::new() };
        if method == "OPTIONS" {
            let h = format!(
                "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, HEAD, OPTIONS\r\nAccess-Control-Allow-Headers: {}\r\nAccess-Control-Max-Age: 600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                acr_headers.as_deref().unwrap_or("*")
            );
            conn.write_all(h.as_bytes())?;
            return Ok(());
        }

        let media = self.shared.lock().unwrap().current.clone();
        let media = media.filter(|m| {
            path.starts_with(&format!("/media/{}.", m.id)) || path == format!("/media/{}", m.id) || (m.is_hls() && path.starts_with(&format!("/media/{}/", m.id)))
        });
        if let Some(m) = &media {
            let mut sh = self.shared.lock().unwrap();
            if !sh.hits.contains(&m.id) {
                sh.hits.push(m.id);
            }
        }
        let Some(media) = media else {
            log(format!("  404 (media curent: {:?})", self.shared.lock().unwrap().current.as_ref().map(|m| m.id)));
            conn.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
            return Ok(());
        };
        if media.is_hls() {
            let rest = path.strip_prefix(&format!("/media/{}/", media.id)).unwrap_or("").to_string();
            if !self.hls_running(&media) {
                // e.g. the TV reloads after the encoder was stopped: start it again.
                if let Err(e) = self.start_hls(&media) {
                    log(format!("  HLS nu pornește: {e}"));
                }
            }
            return self.serve_hls(&mut conn, &media, &rest, head, &cors);
        }
        let mut common = format!(
            "Content-Type: {}\r\ntransferMode.dlna.org: {}\r\ncontentFeatures.dlna.org: {}\r\nServer: macOS UPnP/1.0 DLNADOC/1.50 TVCast/0.1\r\nConnection: close\r\nCache-Control: no-cache\r\n{cors}",
            media.wire_mime(),
            media.transfer_mode(),
            media.content_features()
        );
        if real_time_info && media.is_live() {
            common.push_str("realTimeInfo.dlna.org: DLNA.ORG_TLAG=*\r\n");
        }

        match &media.source {
            Source::File(p) => {
                let mut f = match std::fs::File::open(p) {
                    Ok(f) => f,
                    Err(e) => {
                        log(format!("  nu pot deschide {}: {e}", p.display()));
                        self.shared.lock().unwrap().ffmpeg_error = Some(crate::i18n::trf(
                            "The Mac won't let TV Cast read the file ({}). If it is in Desktop / Documents / Downloads: System Settings → Privacy & Security → Files and Folders → TV Cast → allow.",
                            &[&e],
                        ));
                        conn.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
                        return Ok(());
                    }
                };
                let len = f.metadata()?.len();
                let (start, end) = parse_range(range.as_deref(), len);
                if start >= len && len > 0 {
                    let h = format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\n{common}\r\n");
                    conn.write_all(h.as_bytes())?;
                    return Ok(());
                }
                let count = end - start + 1;
                let h = if range.is_some() {
                    format!("HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{len}\r\nContent-Length: {count}\r\n{common}\r\n")
                } else {
                    format!("HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {len}\r\n{common}\r\n")
                };
                conn.write_all(h.as_bytes())?;
                if !head {
                    f.seek(SeekFrom::Start(start))?;
                    let n = std::io::copy(&mut f.take(count), &mut conn).unwrap_or(0);
                    self.shared.lock().unwrap().sent += n;
                }
            }
            _ => {
                let live = media.is_live();
                let mut extra = String::new();
                if live {
                    // Experiment hook: a fake (huge) length for the live stream.
                    if let Some(n) = crate::media::env_nonempty("TVCAST_CONTENT_LENGTH").and_then(|v| v.parse::<u64>().ok()) {
                        extra = format!("Content-Length: {n}\r\n");
                    }
                }
                let h = format!("HTTP/1.1 200 OK\r\nAccept-Ranges: none\r\n{extra}{common}\r\n");
                if live {
                    // No hidden backlog on the Mac: small send buffer (TVCAST_SNDBUF bytes,
                    // 0 = OS default), no Nagle. A TV that stops reading (switched off, Wi-Fi
                    // gone without closing TCP) must not keep the capture running: writes time
                    // out after 5 s and keepalive notices a dead peer.
                    let _ = conn.set_nodelay(true);
                    let sndbuf = crate::media::env_nonempty("TVCAST_SNDBUF").and_then(|v| v.parse::<usize>().ok()).unwrap_or(128 * 1024);
                    let sock = socket2::SockRef::from(&conn);
                    if sndbuf > 0 {
                        let _ = sock.set_send_buffer_size(sndbuf);
                    }
                    let ka = socket2::TcpKeepalive::new().with_time(Duration::from_secs(5)).with_interval(Duration::from_secs(2)).with_retries(3);
                    let _ = sock.set_tcp_keepalive(&ka);
                    conn.set_write_timeout(Some(LIVE_WRITE_TIMEOUT))?;
                    log(format!(
                        "  răspuns live media {} (sndbuf {}):\n    {}",
                        media.id,
                        sock.send_buffer_size().map(|b| b.to_string()).unwrap_or("?".into()),
                        h.trim_end().replace("\r\n", "\n    ")
                    ));
                }
                conn.write_all(h.as_bytes())?;
                if head {
                    return Ok(());
                }
                let mut pipe = match Pipeline::spawn(&media) {
                    Ok(p) => p,
                    Err(e) => {
                        log(format!("  nu pot porni ffmpeg / captura pentru media {}: {e}", media.id));
                        let mut sh = self.shared.lock().unwrap();
                        if sh.current.as_ref().map(|m| m.id) == Some(media.id) {
                            sh.ffmpeg_error = Some(format!("Nu am putut porni conversia / captura: {e}"));
                        }
                        return Err(e);
                    }
                };
                let mut out = pipe.ffmpeg.stdout.take().unwrap();
                let threads = pipe.take_threads();
                let errors = pipe.errors.clone();
                log(format!("  pornesc ffmpeg pentru media {}", media.id));
                let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
                let old = {
                    // Only one live encoder at a time: the newest request wins. The media may
                    // have been replaced / cleared while the processes started: then give up.
                    let mut sh = self.shared.lock().unwrap();
                    if sh.current.as_ref().map(|m| m.id) != Some(media.id) {
                        drop(sh);
                        log(format!("  media {} nu mai e curentă: opresc procesele abia pornite", media.id));
                        drop(pipe);
                        drop(out);
                        for th in threads {
                            let _ = th.join();
                        }
                        return Ok(());
                    }
                    sh.stream_start = None;
                    self.conn_bytes.store(0, Ordering::Relaxed);
                    sh.child.replace((token, pipe))
                };
                drop(old);
                if matches!(media.source, Source::Capture { .. }) {
                    // Watch the helper: if it dies (permission, window closed) stop ffmpeg too.
                    let shared = self.shared.clone();
                    std::thread::spawn(move || loop {
                        std::thread::sleep(Duration::from_millis(250));
                        let mut sh = shared.lock().unwrap();
                        match sh.child.as_mut() {
                            Some((t, p)) if *t == token => {
                                if p.reap() {
                                    break;
                                }
                            }
                            _ => break,
                        }
                    });
                }
                let mut n = 0u64;
                let mut buf = vec![0u8; 64 * 1024];
                let mut slow_writes = 0u32;
                loop {
                    let k = match out.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(k) => k,
                    };
                    let t = Instant::now();
                    if let Err(e) = conn.write_all(&buf[..k]) {
                        if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) {
                            log(format!("  TV-ul nu mai citește de {} s: opresc stream-ul media {}", LIVE_WRITE_TIMEOUT.as_secs(), media.id));
                        } else {
                            log(format!("  scrierea către TV a eșuat: {e}"));
                        }
                        break;
                    }
                    if n == 0 {
                        self.shared.lock().unwrap().stream_start = Some(t);
                    }
                    let blocked = t.elapsed();
                    if media.is_live() && blocked > Duration::from_millis(300) {
                        slow_writes += 1;
                        if slow_writes <= 5 || slow_writes % 50 == 0 {
                            log(format!("  TV-ul citește încet: scrierea a stat {} ms (de {slow_writes} ori)", blocked.as_millis()));
                        }
                    }
                    n += k as u64;
                    self.live.fetch_add(k as u64, Ordering::Relaxed);
                    self.conn_bytes.fetch_add(k as u64, Ordering::Relaxed);
                }
                log(format!("  stream media {} închis după {} KB", media.id, n / 1024));
                let (exited_alone, helper_code, mine) = {
                    let mut sh = self.shared.lock().unwrap();
                    sh.sent += n;
                    match sh.child.take() {
                        Some((t, mut p)) if t == token => {
                            p.reap();
                            let exited = p.helper_code.is_some() || matches!(p.ffmpeg.try_wait(), Ok(Some(st)) if !st.success());
                            let code = p.helper_code;
                            drop(p);
                            (exited, code, true)
                        }
                        other => {
                            sh.child = other;
                            (false, None, false)
                        }
                    }
                };
                for th in threads {
                    let _ = th.join();
                }
                let lines = errors.lock().unwrap().clone();
                if mine && n == 0 && (exited_alone || !lines.is_empty()) {
                    // ffmpeg / the helper failed before producing anything: remember why.
                    let last = lines.last().cloned().unwrap_or_else(|| "ffmpeg nu a produs date".into());
                    let msg = match (&media.source, helper_code) {
                        (Source::Capture { .. }, Some(2)) => crate::media::screen_permission_hint(),
                        (Source::Capture { .. }, Some(3)) => crate::media::window_gone_hint(),
                        (Source::Capture { .. }, _) => crate::i18n::trf("The capture did not start ({})", &[&last]),
                        (Source::Screen { .. }, _) => format!("{} ({last})", crate::media::screen_permission_hint()),
                        _ => last,
                    };
                    self.shared.lock().unwrap().ffmpeg_error = Some(msg);
                }
            }
        }
        Ok(())
    }
}

fn parse_range(r: Option<&str>, len: u64) -> (u64, u64) {
    let last = len.saturating_sub(1);
    let Some(r) = r.and_then(|r| r.strip_prefix("bytes=")) else { return (0, last) };
    let first = r.split(',').next().unwrap_or("");
    let (a, b) = first.split_once('-').unwrap_or((first, ""));
    match (a.trim().parse::<u64>().ok(), b.trim().parse::<u64>().ok()) {
        (Some(s), Some(e)) => (s, e.min(last)),
        (Some(s), None) => (s, last),
        (None, Some(n)) => (len.saturating_sub(n), last),
        _ => (0, last),
    }
}
