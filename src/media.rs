//! What we send to the TV: a file served as-is, an ffmpeg conversion, or a live screen capture.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// HLS playlist (what Google Cast gets for conversions and live capture).
pub const HLS_MIME: &str = "application/vnd.apple.mpegurl";
/// ADTS AAC stream (what Google Cast gets for converted audio).
pub const ADTS_MIME: &str = "audio/aac";

/// Kind of TV the media is prepared for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// DLNA renderers: files as-is, conversions as one MPEG-TS / LPCM HTTP stream.
    Dlna,
    /// Google Cast Default Media Receiver: MP4 / WebM / common audio as-is, everything else
    /// as HLS (video) or ADTS AAC (audio).
    Cast,
}

pub fn find_tool(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = vec![];
    // A copy bundled next to the app binary wins.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.to_path_buf());
            dirs.push(d.join("../Resources/bin"));
        }
    }
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin", "/usr/bin"] {
        dirs.push(PathBuf::from(d));
    }
    if let Ok(p) = std::env::var("PATH") {
        dirs.extend(std::env::split_paths(&p));
    }
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

/// The ScreenCaptureKit helper: `Contents/MacOS/tvcast-capture` inside the app, or
/// `target/tvcast-capture` next to a dev build (`target/release/tvcast` → `../tvcast-capture`).
pub fn capture_helper() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            for p in [d.join("tvcast-capture"), d.join("../tvcast-capture"), d.join("../../target/tvcast-capture")] {
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    find_tool("tvcast-capture")
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Video,
    Audio,
    Image,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Codec {
    Copy,
    Encode,
    None,
}

#[derive(Clone, Debug)]
pub enum Source {
    /// Sent byte-for-byte, with HTTP Range support (TV can seek natively).
    File(PathBuf),
    /// Converted on the fly by ffmpeg to MPEG-TS (video) or MP3 (audio).
    Transcode { inputs: Vec<String>, video: Codec, audio: Codec, start: f64, is_url: bool },
    /// Live capture of a Mac display (and optionally an audio device such as BlackHole).
    Screen { video_index: String, audio_index: Option<String>, fps: u32, crop: Option<Crop> },
    /// Live capture through the ScreenCaptureKit helper (`tvcast-capture stream … | ffmpeg`).
    ///
    /// The helper writes NV12 frames of exactly `width`×`height` (the TV picture): it fits and
    /// letterboxes the source itself, so ffmpeg does no scaling at all. `source_rect` (display
    /// mode only) is the chosen area in display POINTS, passed as `--source-rect x,y,w,h`; the
    /// helper captures just that area (ScreenCaptureKit `sourceRect`).
    Capture {
        target: CaptureTarget,
        mac_audio: bool,
        fps: u32,
        width: u32,
        height: u32,
        low_latency: bool,
        source_rect: Option<Crop>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CaptureTarget {
    /// CGDirectDisplayID
    Display(u32),
    /// CGWindowID
    Window(u32),
}

/// Area of the screen (x, y, width, height): capture pixels for the avfoundation path, display points for `Source::Capture`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Crop {
    /// From a normalized rectangle (0..1) over a frame of `fw`×`fh` pixels; sizes kept even for H.264.
    pub fn from_norm(n: [f32; 4], fw: u32, fh: u32) -> Crop {
        let even = |v: f32| ((v.max(0.0) as u32) / 2) * 2;
        let x = even(n[0] * fw as f32).min(fw.saturating_sub(16));
        let y = even(n[1] * fh as f32).min(fh.saturating_sub(16));
        let w = even(n[2] * fw as f32).clamp(16, fw - x);
        let h = even(n[3] * fh as f32).clamp(16, fh - y);
        Crop { x, y, w: w / 2 * 2, h: h / 2 * 2 }
    }
    pub fn parse(s: &str) -> Option<Crop> {
        let v: Vec<u32> = s.split(',').filter_map(|p| p.trim().parse().ok()).collect();
        (v.len() == 4).then(|| Crop { x: v[0] / 2 * 2, y: v[1] / 2 * 2, w: v[2] / 2 * 2, h: v[3] / 2 * 2 })
    }
}

#[derive(Clone, Debug)]
pub struct Media {
    pub id: u64,
    pub title: String,
    pub kind: Kind,
    pub mime: String,
    pub source: Source,
    pub duration: Option<f64>,
}

impl Media {
    pub fn ext(&self) -> &'static str {
        match self.mime.as_str() {
            "video/mp4" => ".mp4",
            "video/x-matroska" => ".mkv",
            "video/avi" | "video/x-msvideo" => ".avi",
            "video/x-ms-wmv" => ".wmv",
            "video/mpeg" => ".mpg",
            "audio/mpeg" => ".mp3",
            "audio/wav" => ".wav",
            "audio/L16;rate=44100;channels=2" => ".pcm",
            "image/jpeg" => ".jpg",
            "video/webm" => ".webm",
            "audio/aac" => ".aac",
            "audio/mp4" => ".m4a",
            "audio/flac" => ".flac",
            "audio/ogg" => ".ogg",
            HLS_MIME => ".m3u8",
            _ => ".bin",
        }
    }
    pub fn is_stream(&self) -> bool {
        !matches!(self.source, Source::File(_))
    }
    pub fn can_seek(&self) -> bool {
        match self.source {
            Source::File(_) => self.kind != Kind::Image,
            Source::Transcode { .. } => self.duration.is_some(),
            Source::Screen { .. } | Source::Capture { .. } => false,
        }
    }
    pub fn is_live(&self) -> bool {
        matches!(self.source, Source::Screen { .. } | Source::Capture { .. })
    }
    /// Served as an HLS playlist + segments written by ffmpeg into `hls_dir()`.
    pub fn is_hls(&self) -> bool {
        self.mime == HLS_MIME
    }
    pub fn hls_dir(&self) -> PathBuf {
        std::env::temp_dir().join(format!("tvcast-hls-{}-{}", std::process::id(), self.id))
    }
    /// HLS muxer arguments (the playlist is the output). Live: a short sliding window of
    /// `TVCAST_HLS_TIME`-second segments (default 1). Conversions: an EVENT playlist that keeps
    /// every 4-second segment, so the TV can start at 0 and seek back.
    fn hls_output_args(&self) -> Vec<String> {
        let dir = self.hls_dir();
        let live = self.is_live();
        let time = if live { env_nonempty("TVCAST_HLS_TIME").unwrap_or_else(|| "1".into()) } else { "4".into() };
        let mut a: Vec<String> = vec!["-f".into(), "hls".into(), "-hls_time".into(), time];
        if live {
            a.extend(["-hls_list_size", "6", "-hls_flags", "delete_segments+independent_segments+omit_endlist+temp_file"].map(String::from));
        } else {
            a.extend(["-hls_list_size", "0", "-hls_playlist_type", "event", "-hls_flags", "independent_segments+temp_file"].map(String::from));
        }
        a.push("-hls_segment_filename".into());
        a.push(dir.join("seg%05d.ts").to_string_lossy().into_owned());
        a.push(dir.join("index.m3u8").to_string_lossy().into_owned());
        a
    }
    pub fn content_features(&self) -> String {
        let pn = match self.mime.as_str() {
            "image/jpeg" => "DLNA.ORG_PN=JPEG_LRG;",
            "audio/mpeg" => "DLNA.ORG_PN=MP3;",
            "audio/L16;rate=44100;channels=2" => "DLNA.ORG_PN=LPCM;",
            _ => "",
        };
        if self.is_live() {
            live_content_features()
        } else if self.is_stream() {
            format!("{pn}DLNA.ORG_OP=00;DLNA.ORG_CI=1;DLNA.ORG_FLAGS=01700000000000000000000000000000")
        } else if self.kind == Kind::Image {
            format!("{pn}DLNA.ORG_OP=00;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=00f00000000000000000000000000000")
        } else {
            format!("{pn}DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000")
        }
    }
    /// Mime sent to the TV (HTTP Content-Type and DIDL protocolInfo). Live streams can be
    /// overridden with `TVCAST_MIME` (experiment, e.g. `video/vnd.dlna.mpeg-tts`, `video/mp2t`).
    pub fn wire_mime(&self) -> String {
        if self.is_live() {
            if let Some(m) = env_nonempty("TVCAST_MIME") {
                return m;
            }
        }
        self.mime.clone()
    }
    pub fn protocol_info(&self) -> String {
        format!("http-get:*:{}:{}", self.wire_mime(), self.content_features())
    }
    pub fn upnp_class(&self) -> &'static str {
        match self.kind {
            Kind::Video => "object.item.videoItem",
            Kind::Audio => "object.item.audioItem.musicTrack",
            Kind::Image => "object.item.imageItem.photo",
        }
    }
    pub fn transfer_mode(&self) -> &'static str {
        if self.kind == Kind::Image {
            "Interactive"
        } else {
            "Streaming"
        }
    }
    /// Same media, restarted from `secs` (used to seek inside a conversion).
    pub fn restarted_at(&self, secs: f64) -> Media {
        let mut m = self.clone();
        m.id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        if let Source::Transcode { start, .. } = &mut m.source {
            *start = secs;
        }
        m
    }

    /// ffmpeg arguments for streamed sources (output to stdout). `audio_fifo` is the FIFO the
    /// capture helper writes Mac audio to (only for `Source::Capture` with `mac_audio`).
    pub fn ffmpeg_args(&self, audio_fifo: Option<&Path>) -> Vec<String> {
        let mut a: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-nostdin".into()];
        let s = |x: &str| x.to_string();
        match &self.source {
            Source::File(_) => {}
            Source::Transcode { inputs, video, audio, start, is_url } => {
                for inp in inputs {
                    if *is_url {
                        a.extend(["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "5"].map(s));
                        a.extend(["-user_agent", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15"].map(s));
                    }
                    if *start > 0.0 {
                        a.extend([s("-ss"), format!("{start:.2}")]);
                    }
                    a.extend([s("-i"), inp.clone()]);
                }
                if self.kind == Kind::Audio && self.mime == ADTS_MIME {
                    a.extend(["-map", "0:a:0", "-vn", "-c:a", "aac", "-b:a", "192k", "-ac", "2", "-ar", "48000", "-f", "adts", "pipe:1"].map(s));
                    return a;
                }
                if self.kind == Kind::Audio {
                    // Raw LPCM (DLNA "audio/L16"): needs no extra encoder library and every DLNA TV plays it.
                    a.extend(["-map", "0:a:0", "-vn", "-c:a", "pcm_s16be", "-ar", "44100", "-ac", "2", "-f", "s16be", "pipe:1"].map(s));
                    return a;
                }
                let audio_input = if inputs.len() > 1 { "1:a:0?" } else { "0:a:0?" };
                a.extend(["-map", "0:v:0", "-map", audio_input, "-sn", "-dn"].map(s));
                match video {
                    Codec::Copy => a.extend(["-c:v", "copy"].map(s)),
                    _ => a.extend(
                        [
                            "-vf", "scale=w=1920:h=1080:force_original_aspect_ratio=decrease:force_divisible_by=2,format=yuv420p",
                            "-c:v", "h264_videotoolbox", "-profile:v", "high", "-level", "4.1",
                            "-b:v", "8M", "-maxrate", "10M", "-bufsize", "16M", "-g", "50",
                        ]
                        .map(s),
                    ),
                }
                match audio {
                    Codec::Copy => a.extend(["-c:a", "copy"].map(s)),
                    _ => a.extend(["-c:a", "aac", "-b:a", "192k", "-ac", "2", "-ar", "48000"].map(s)),
                }
                if self.is_hls() {
                    a.extend(self.hls_output_args());
                } else {
                    a.extend(["-f", "mpegts", "-mpegts_flags", "+resend_headers", "pipe:1"].map(s));
                }
            }
            Source::Screen { video_index, audio_index, fps, crop } => {
                let fps = fps.to_string();
                a.extend(["-f", "avfoundation", "-capture_cursor", "1", "-pixel_format", "nv12", "-framerate"].map(s));
                a.push(fps.clone());
                // Screen + sound must come from ONE avfoundation input: two separate inputs
                // block each other and the video freezes after the first frame.
                let (input, amap) = match audio_index {
                    Some(ai) => (format!("{video_index}:{ai}"), "0:a"),
                    None => (format!("{video_index}:none"), "1:a"),
                };
                a.extend([s("-i"), input]);
                if audio_index.is_none() {
                    a.extend(["-f", "lavfi", "-i", "anullsrc=channel_layout=stereo:sample_rate=48000"].map(s));
                }
                let crop_f = crop.map(|c| format!("crop={}:{}:{}:{},", c.w, c.h, c.x, c.y)).unwrap_or_default();
                a.extend([s("-map"), s("0:v"), s("-map"), s(amap), s("-af"), s("aresample=async=1000"), s("-vf")]);
                a.push(format!(
                    "{crop_f}scale=w=1920:h=1080:force_original_aspect_ratio=decrease:force_divisible_by=2,pad=1920:1080:(ow-iw)/2:(oh-ih)/2,format=yuv420p"
                ));
                a.extend(
                    [
                        "-c:v", "h264_videotoolbox", "-realtime", "1", "-profile:v", "high", "-level", "4.1",
                        "-b:v", "6M", "-maxrate", "8M", "-bufsize", "4M",
                    ]
                    .map(s),
                );
                a.extend([s("-g"), fps.clone(), s("-r"), fps]);
                a.extend(["-c:a", "aac", "-b:a", "160k", "-ac", "2", "-ar", "48000"].map(s));
                if self.is_hls() {
                    a.extend(self.hls_output_args());
                } else {
                    a.extend(["-f", "mpegts", "-muxdelay", "0", "-muxpreload", "0", "-flush_packets", "1", "pipe:1"].map(s));
                }
            }
            Source::Capture { mac_audio, fps, width, height, low_latency, .. } => {
                // Raw NV12 frames from the helper on stdin, already width×height. Tiny queues: if
                // the TV stops reading, the helper blocks / drops frames instead of a backlog
                // piling up here. Both raw inputs are stamped with the wall clock on arrival, so a
                // stall on one side shows up as a gap instead of shifting it against the other.
                // One shared clock: ffmpeg would normally shift each input to start at 0 on its
                // own (and cannot for the FIFO, whose start is unknown when probing), so keep
                // the timestamps (-copyts) and subtract the same "now" from both inputs.
                let wall_audio = *mac_audio && audio_fifo.is_some();
                let epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
                let shift = format!("-{epoch:.6}");
                a.extend(["-probesize", "32", "-analyzeduration", "0", "-use_wallclock_as_timestamps", "1"].map(s));
                if wall_audio {
                    a.extend([s("-itsoffset"), shift.clone()]);
                }
                a.extend(["-f", "rawvideo", "-pix_fmt", "nv12", "-s"].map(s));
                a.push(format!("{width}x{height}"));
                a.extend([s("-framerate"), fps.to_string(), s("-i"), s("pipe:0")]);
                match (wall_audio, audio_fifo) {
                    (true, Some(f)) => {
                        a.extend(["-use_wallclock_as_timestamps", "1", "-itsoffset"].map(s));
                        a.push(shift);
                        a.extend(["-f", "f32le", "-ar", "48000", "-ac", "2", "-i"].map(s));
                        a.push(f.to_string_lossy().into_owned());
                        a.push(s("-copyts"));
                    }
                    _ => a.extend(["-f", "lavfi", "-i", "anullsrc=channel_layout=stereo:sample_rate=48000"].map(s)),
                }
                // Audio follows its timestamps (stretch / pad / trim). Video keeps its real capture
                // timestamps (vfr): CFR would fill the gap before the first real frame with a burst of
                // duplicates, and that burst becomes permanent delay on the TV.
                a.extend(["-af", "aresample=async=1000", "-fps_mode", "vfr"].map(s));
                a.extend(["-map", "0:v", "-map", "1:a"].map(s));
                if self.is_hls() {
                    a.extend(cast_live_encoder_args(*fps, *low_latency));
                    a.extend(self.hls_output_args());
                } else {
                    a.extend(live_output_args(*fps, *low_latency));
                }
            }
        }
        a
    }

    /// Arguments for `tvcast-capture` (only for `Source::Capture`).
    pub fn helper_args(&self, audio_fifo: Option<&Path>) -> Vec<String> {
        let Source::Capture { target, fps, width, height, source_rect, .. } = &self.source else { return vec![] };
        let mut a = vec!["stream".to_string()];
        match target {
            CaptureTarget::Display(id) => a.extend(["--display".to_string(), id.to_string()]),
            CaptureTarget::Window(id) => a.extend(["--window".to_string(), id.to_string()]),
        }
        a.extend(["--width".into(), width.to_string(), "--height".into(), height.to_string(), "--fps".into(), fps.to_string()]);
        if let (CaptureTarget::Display(_), Some(r)) = (target, source_rect) {
            a.extend(["--source-rect".into(), format!("{},{},{},{}", r.x, r.y, r.w, r.h)]);
        }
        if let Some(f) = audio_fifo {
            a.extend(["--audio-fifo".into(), f.to_string_lossy().into_owned()]);
        }
        a
    }
}

/// contentFeatures for live screen streams. Default = the flags known to play on the LG
/// (streaming + background + stall + DLNA 1.5). `TVCAST_DLNA_FLAGS` picks an experiment:
/// `B` (sender-paced + S0/SN increasing), `C` (sender-paced minimal), `D` (no FLAGS),
/// or a raw 8/32-hex-digit FLAGS value.
fn live_content_features() -> String {
    const BASE: &str = "DLNA.ORG_OP=00;DLNA.ORG_CI=1";
    let flags = |hex8: &str| format!("{BASE};DLNA.ORG_FLAGS={hex8}000000000000000000000000");
    match std::env::var("TVCAST_DLNA_FLAGS").unwrap_or_default().trim() {
        "B" | "b" => flags("8D100000"),
        "C" | "c" => flags("81100000"),
        "D" | "d" => BASE.to_string(),
        v if (v.len() == 8 || v.len() == 32) && v.chars().all(|c| c.is_ascii_hexdigit()) => {
            format!("{BASE};DLNA.ORG_FLAGS={}", if v.len() == 8 { format!("{v}000000000000000000000000") } else { v.to_string() })
        }
        _ => flags("01700000"),
    }
}

/// Encoder + muxer settings for live capture. VideoToolbox in real-time mode, no B-frames,
/// small VBV buffer, TS muxer without preload delay that flushes every frame.
/// `TVCAST_MUXRATE` (e.g. `16M`) pads the TS to a constant byte rate (experiment: may shrink
/// the TV's prebuffer delay). Never combine `-constant_bit_rate` with `-flags +low_delay`.
fn live_output_args(fps: u32, low_latency: bool) -> Vec<String> {
    // Experiment hook: `TVCAST_FFMPEG_OUT` replaces every encoder + muxer argument (split on
    // whitespace); the output is always stdout.
    if let Some(custom) = env_nonempty("TVCAST_FFMPEG_OUT") {
        let mut a: Vec<String> = custom.split_whitespace().map(String::from).collect();
        if a.last().map(String::as_str) != Some("pipe:1") {
            a.push("pipe:1".into());
        }
        return a;
    }
    // Measured on the LG NetCast: the TV starts playing once it holds ~2.4 MB of real A/V data
    // (or after a ~11 s timer), and the lag then stays at that buffer. A still desktop encodes to
    // very little data, so the TV sat on its timer (~11 s lag). Every frame a keyframe (-g 1) at a
    // high bitrate fills that buffer in ~1.5 s: measured ~1 s end-to-end lag at 720p/16M.
    let (b, max, buf) = if low_latency { ("16M", "20M", "2M") } else { ("20M", "25M", "3M") };
    let mut a: Vec<String> = [
        "-c:v", "h264_videotoolbox", "-realtime", "1", "-prio_speed", "1", "-bf", "0", "-profile:v", "high", "-level", "4.1",
        "-b:v", b, "-maxrate", max, "-bufsize", buf,
        "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv",
    ]
    .iter()
    .map(|x| x.to_string())
    .collect();
    let _ = fps;
    a.extend(["-g".to_string(), "1".to_string()]);
    a.extend(
        ["-c:a", "aac", "-b:a", "128k", "-ac", "2", "-ar", "48000", "-f", "mpegts", "-muxdelay", "0", "-muxpreload", "0", "-flush_packets", "1", "-pcr_period", "20", "-pat_period", "0.1"]
            .iter()
            .map(|x| x.to_string()),
    );
    if let Ok(r) = std::env::var("TVCAST_MUXRATE") {
        if !r.trim().is_empty() {
            a.extend(["-muxrate".to_string(), r.trim().to_string()]);
        }
    }
    a.push("pipe:1".into());
    a
}

/// Encoder settings for live capture to Google Cast (HLS). The Cast player buffers whole
/// segments, so no every-frame keyframes here: one keyframe per second (forced on the clock,
/// so segments cut at 1 s even when a still screen sends few frames) at a moderate bitrate.
fn cast_live_encoder_args(fps: u32, low_latency: bool) -> Vec<String> {
    let (b, max, buf) = if low_latency { ("6M", "8M", "4M") } else { ("10M", "12M", "8M") };
    let time = env_nonempty("TVCAST_HLS_TIME").and_then(|t| t.parse::<f64>().ok()).unwrap_or(1.0).max(0.2);
    let mut a: Vec<String> = [
        "-c:v", "h264_videotoolbox", "-realtime", "1", "-prio_speed", "1", "-bf", "0", "-profile:v", "high", "-level", "4.1",
        "-b:v", b, "-maxrate", max, "-bufsize", buf,
        "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv",
    ]
    .iter()
    .map(|x| x.to_string())
    .collect();
    a.extend(["-g".to_string(), (fps.max(1) * 2).to_string(), "-force_key_frames".to_string(), format!("expr:gte(t,n_forced*{time})")]);
    a.extend(["-c:a", "aac", "-b:a", "128k", "-ac", "2", "-ar", "48000"].iter().map(|x| x.to_string()));
    a
}

/// Value of an environment variable, trimmed, if set and not empty.
pub fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Output of a child process run with a deadline.
pub struct Bounded {
    pub status: Option<std::process::ExitStatus>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
}

/// Run `cmd` (stdin closed, stdout + stderr captured) and kill it if it is still running after
/// `limit` (e.g. a pending macOS permission prompt), so no caller waits forever and no
/// orphan is left behind.
pub fn run_bounded(mut cmd: Command, limit: std::time::Duration) -> std::io::Result<Bounded> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let t_out = std::thread::spawn(move || {
        let mut v = vec![];
        let _ = out.read_to_end(&mut v);
        v
    });
    let t_err = std::thread::spawn(move || {
        let mut v = vec![];
        let _ = err.read_to_end(&mut v);
        v
    });
    let start = std::time::Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if start.elapsed() >= limit => {
                timed_out = true;
                let _ = child.kill();
                break child.wait().ok();
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(_) => {
                let _ = child.kill();
                break child.wait().ok();
            }
        }
    };
    // A grandchild could keep the pipes open; the readers end when the child's copies close.
    let stdout = t_out.join().unwrap_or_default();
    let stderr = t_err.join().unwrap_or_default();
    Ok(Bounded { status, stdout, stderr, timed_out })
}

#[derive(Default, Debug)]
struct Probe {
    duration: Option<f64>,
    vcodec: Option<String>,
    acodec: Option<String>,
    width: u64,
    height: u64,
    pix_fmt: String,
}

fn probe(input: &str) -> Option<Probe> {
    let ffprobe = find_tool("ffprobe")?;
    let out = Command::new(ffprobe)
        .args(["-v", "error", "-show_entries", "format=duration:stream=codec_type,codec_name,width,height,pix_fmt", "-of", "json", input])
        .output()
        .ok()?;
    let j: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let mut p = Probe {
        duration: j["format"]["duration"].as_str().and_then(|d| d.parse().ok()),
        ..Default::default()
    };
    for st in j["streams"].as_array().cloned().unwrap_or_default() {
        let name = st["codec_name"].as_str().unwrap_or("").to_string();
        match st["codec_type"].as_str() {
            Some("video") if p.vcodec.is_none() && name != "mjpeg" && name != "png" => {
                p.vcodec = Some(name);
                p.width = st["width"].as_u64().unwrap_or(0);
                p.height = st["height"].as_u64().unwrap_or(0);
                p.pix_fmt = st["pix_fmt"].as_str().unwrap_or("").to_string();
            }
            Some("audio") if p.acodec.is_none() => p.acodec = Some(name),
            _ => {}
        }
    }
    Some(p)
}

fn ext_of(p: &Path) -> String {
    p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

fn title_of(p: &Path) -> String {
    p.file_stem().and_then(|s| s.to_str()).unwrap_or("Media").to_string()
}

const IMAGE_EXT: &[&str] = &["jpg", "jpeg", "png", "heic", "heif", "webp", "gif", "tif", "tiff", "bmp"];
const AUDIO_EXT: &[&str] = &["mp3", "wav", "m4a", "aac", "flac", "ogg", "opus", "wma", "aiff", "aif", "alac"];

/// Video codecs this generation of DLNA TVs decodes natively.
fn video_ok(p: &Probe) -> bool {
    matches!(p.vcodec.as_deref(), Some("h264" | "mpeg4" | "mpeg2video" | "msmpeg4v3" | "wmv3" | "vc1"))
        && p.width <= 1920
        && p.height <= 1088
        && (p.pix_fmt.is_empty() || p.pix_fmt == "yuv420p" || p.pix_fmt == "yuvj420p")
}

fn audio_ok(p: &Probe) -> bool {
    matches!(p.acodec.as_deref(), None | Some("aac" | "mp3" | "ac3" | "mp2" | "wmav2" | "pcm_s16le"))
}

fn new_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// Decide how to send a local file to a DLNA TV. `force_convert` always re-encodes video.
pub fn from_file(path: &Path, force_convert: bool) -> Result<Media, String> {
    from_file_for(path, force_convert, Target::Dlna)
}

/// Decide how to send a local file to a TV of kind `target`.
pub fn from_file_for(path: &Path, force_convert: bool, target: Target) -> Result<Media, String> {
    if !path.is_file() {
        return Err(crate::i18n::trf("File not found: {}", &[&path.display()]));
    }
    let ext = ext_of(path);
    let title = title_of(path);
    if IMAGE_EXT.contains(&ext.as_str()) {
        let file = if ext == "jpg" || ext == "jpeg" {
            path.to_path_buf()
        } else {
            let out = std::env::temp_dir().join(format!("tvcast-{}.jpg", new_id()));
            let st = Command::new("/usr/bin/sips")
                .args(["-s", "format", "jpeg", "-Z", "1920"])
                .arg(path)
                .arg("--out")
                .arg(&out)
                .output()
                .map_err(|e| e.to_string())?;
            if !st.status.success() {
                return Err(crate::i18n::tr("Could not convert the picture to JPEG."));
            }
            out
        };
        return Ok(Media { id: new_id(), title, kind: Kind::Image, mime: "image/jpeg".into(), source: Source::File(file), duration: None });
    }
    let p = probe(&path.to_string_lossy()).unwrap_or_default();
    if target == Target::Cast {
        return cast_file(path, &ext, title, &p, force_convert);
    }
    if AUDIO_EXT.contains(&ext.as_str()) || (p.vcodec.is_none() && p.acodec.is_some()) {
        let (mime, source) = match ext.as_str() {
            "mp3" if !force_convert => ("audio/mpeg", Source::File(path.to_path_buf())),
            "wav" if !force_convert => ("audio/wav", Source::File(path.to_path_buf())),
            _ => (
                "audio/L16;rate=44100;channels=2",
                Source::Transcode { inputs: vec![path.to_string_lossy().into()], video: Codec::None, audio: Codec::Encode, start: 0.0, is_url: false },
            ),
        };
        ensure_ffmpeg(&source)?;
        return Ok(Media { id: new_id(), title, kind: Kind::Audio, mime: mime.into(), source, duration: p.duration });
    }
    if p.vcodec.is_none() {
        return Err(crate::i18n::tr("This file is not a video, song or picture I can read."));
    }
    let direct_mime = match ext.as_str() {
        "mp4" | "m4v" => Some("video/mp4"),
        "mkv" => Some("video/x-matroska"),
        "avi" => Some("video/avi"),
        "wmv" | "asf" => Some("video/x-ms-wmv"),
        "mpg" | "mpeg" | "ts" | "m2ts" | "mts" => Some("video/mpeg"),
        _ => None,
    };
    if let (Some(mime), false, true, true) = (direct_mime, force_convert, video_ok(&p), audio_ok(&p)) {
        return Ok(Media { id: new_id(), title, kind: Kind::Video, mime: mime.into(), source: Source::File(path.to_path_buf()), duration: p.duration });
    }
    let video = if video_ok(&p) && p.vcodec.as_deref() == Some("h264") && !force_convert { Codec::Copy } else { Codec::Encode };
    let audio = if matches!(p.acodec.as_deref(), Some("aac" | "mp3" | "ac3")) && !force_convert { Codec::Copy } else { Codec::Encode };
    let source = Source::Transcode { inputs: vec![path.to_string_lossy().into()], video, audio, start: 0.0, is_url: false };
    ensure_ffmpeg(&source)?;
    Ok(Media { id: new_id(), title, kind: Kind::Video, mime: "video/mpeg".into(), source, duration: p.duration })
}

/// Video codecs the Default Media Receiver decodes on every Cast device (H.264 up to 1080p).
fn cast_h264_ok(p: &Probe) -> bool {
    p.vcodec.as_deref() == Some("h264") && p.width <= 1920 && p.height <= 1088 && (p.pix_fmt.is_empty() || p.pix_fmt == "yuv420p" || p.pix_fmt == "yuvj420p")
}

/// A local file for Google Cast: played as-is when the Default Media Receiver supports it,
/// otherwise converted to HLS (video) or ADTS AAC (audio).
fn cast_file(path: &Path, ext: &str, title: String, p: &Probe, force_convert: bool) -> Result<Media, String> {
    let file = |kind, mime: &str| Ok(Media { id: new_id(), title: title.clone(), kind, mime: mime.into(), source: Source::File(path.to_path_buf()), duration: p.duration });
    let input = vec![path.to_string_lossy().into_owned()];
    if AUDIO_EXT.contains(&ext) || (p.vcodec.is_none() && p.acodec.is_some()) {
        let direct = match (ext, p.acodec.as_deref()) {
            ("mp3", _) => Some("audio/mpeg"),
            ("wav", Some("pcm_s16le" | "pcm_s24le" | "pcm_u8")) => Some("audio/wav"),
            ("m4a" | "aac", Some("aac")) => Some(if ext == "aac" { "audio/aac" } else { "audio/mp4" }),
            ("flac", _) => Some("audio/flac"),
            ("ogg" | "opus", Some("vorbis" | "opus")) => Some("audio/ogg"),
            _ => None,
        };
        if let (Some(mime), false) = (direct, force_convert) {
            return file(Kind::Audio, mime);
        }
        let source = Source::Transcode { inputs: input, video: Codec::None, audio: Codec::Encode, start: 0.0, is_url: false };
        ensure_ffmpeg(&source)?;
        return Ok(Media { id: new_id(), title, kind: Kind::Audio, mime: ADTS_MIME.into(), source, duration: p.duration });
    }
    if p.vcodec.is_none() {
        return Err(crate::i18n::tr("This file is not a video, song or picture I can read."));
    }
    let audio_mp4 = matches!(p.acodec.as_deref(), None | Some("aac" | "mp3"));
    let audio_webm = matches!(p.acodec.as_deref(), None | Some("opus" | "vorbis"));
    if !force_convert {
        if matches!(ext, "mp4" | "m4v" | "mov") && cast_h264_ok(p) && audio_mp4 {
            return file(Kind::Video, "video/mp4");
        }
        if ext == "webm" && matches!(p.vcodec.as_deref(), Some("vp8" | "vp9")) && p.height <= 1088 && audio_webm {
            return file(Kind::Video, "video/webm");
        }
    }
    let video = if cast_h264_ok(p) && !force_convert { Codec::Copy } else { Codec::Encode };
    let audio = if p.acodec.as_deref() == Some("aac") && !force_convert { Codec::Copy } else { Codec::Encode };
    let source = Source::Transcode { inputs: input, video, audio, start: 0.0, is_url: false };
    ensure_ffmpeg(&source)?;
    Ok(Media { id: new_id(), title, kind: Kind::Video, mime: HLS_MIME.into(), source, duration: p.duration })
}

/// Live media (screen / window capture) re-targeted to Google Cast: served as HLS.
pub fn for_cast_live(mut m: Media) -> Media {
    if m.is_live() {
        m.mime = HLS_MIME.into();
    }
    m
}

fn ensure_ffmpeg(s: &Source) -> Result<(), String> {
    if matches!(s, Source::File(_)) || find_tool("ffmpeg").is_some() {
        Ok(())
    } else {
        Err(crate::i18n::tr("ffmpeg is missing, so this format can't be converted."))
    }
}

fn looks_like_direct_media(u: &str) -> bool {
    let path = u.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    [".mp4", ".m4v", ".mkv", ".mov", ".webm", ".m3u8", ".ts", ".mp3", ".m4a", ".aac", ".avi", ".mpd", ".flv"].iter().any(|e| path.ends_with(e))
}

/// A web link for a DLNA TV.
pub fn from_url(link: &str, force_convert: bool) -> Result<Media, String> {
    from_url_for(link, force_convert, Target::Dlna)
}

/// A web link: direct media / HLS goes straight to ffmpeg, web pages go through yt-dlp first.
/// The Mac relays it in both cases (TV-side fetching fails on many sites: cookies, CORS, IP-bound links).
pub fn from_url_for(link: &str, force_convert: bool, target: Target) -> Result<Media, String> {
    let link = link.trim();
    if !(link.starts_with("http://") || link.starts_with("https://")) {
        return Err(crate::i18n::tr("The link must start with http:// or https://"));
    }
    if find_tool("ffmpeg").is_none() {
        return Err(crate::i18n::tr("ffmpeg is missing, so web links can't be played."));
    }
    let mut title = url::Url::parse(link)
        .ok()
        .and_then(|u| u.path_segments().and_then(|mut s| s.next_back().map(|x| x.to_string())))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Video web".into());
    let mut inputs = vec![link.to_string()];
    if !looks_like_direct_media(link) {
        let ytdlp = find_tool("yt-dlp").ok_or_else(|| crate::i18n::tr(
            "This link is a web page, not a video file. Install yt-dlp so TV Cast can find the video in it: brew install yt-dlp"),
        )?;
        let out = Command::new(ytdlp)
            .args([
                "--no-playlist", "--no-warnings", "-f",
                "b[vcodec^=avc1][height<=1080]/bv*[vcodec^=avc1][height<=1080]+ba[ext=m4a]/b[height<=1080]/bv*[height<=1080]+ba/b",
                "--print", "title", "-g", link,
            ])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(crate::i18n::trf("yt-dlp found no video: {}", &[&String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("")]));
        }
        let lines: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        let urls: Vec<String> = lines.iter().filter(|l| l.starts_with("http")).cloned().collect();
        if let Some(t) = lines.iter().find(|l| !l.starts_with("http")) {
            title = t.clone();
        }
        if urls.is_empty() {
            return Err(crate::i18n::tr("yt-dlp returned no video link."));
        }
        inputs = urls;
    }
    let p = probe(&inputs[0]).unwrap_or_default();
    let audio_only = p.vcodec.is_none() && p.acodec.is_some() && inputs.len() == 1;
    let video = if !force_convert && video_ok(&p) && p.vcodec.as_deref() == Some("h264") { Codec::Copy } else { Codec::Encode };
    let audio_copy_ok = match target {
        Target::Dlna => matches!(p.acodec.as_deref(), Some("aac" | "mp3" | "ac3")),
        Target::Cast => p.acodec.as_deref() == Some("aac"),
    };
    let audio = if !force_convert && inputs.len() == 1 && audio_copy_ok { Codec::Copy } else { Codec::Encode };
    let mime = match (target, audio_only) {
        (Target::Dlna, true) => "audio/L16;rate=44100;channels=2",
        (Target::Dlna, false) => "video/mpeg",
        (Target::Cast, true) => ADTS_MIME,
        (Target::Cast, false) => HLS_MIME,
    };
    Ok(Media {
        id: new_id(),
        title,
        kind: if audio_only { Kind::Audio } else { Kind::Video },
        mime: mime.into(),
        source: Source::Transcode { inputs, video, audio, start: 0.0, is_url: true },
        duration: p.duration,
    })
}

pub fn screen(video_index: &str, audio_index: Option<&str>, fps: u32, crop: Option<Crop>) -> Result<Media, String> {
    if find_tool("ffmpeg").is_none() {
        return Err(crate::i18n::tr("ffmpeg is missing, so the screen can't be mirrored."));
    }
    Ok(Media {
        id: new_id(),
        title: if crop.is_some() { crate::i18n::tr("Part of the Mac screen") } else { crate::i18n::tr("Mac screen") },
        kind: Kind::Video,
        mime: "video/mpeg".into(),
        source: Source::Screen { video_index: video_index.into(), audio_index: audio_index.map(String::from), fps, crop },
        duration: None,
    })
}

#[derive(Clone, Debug, Default)]
pub struct CaptureDevices {
    pub screens: Vec<(String, String)>,
    pub audio: Vec<(String, String)>,
}

/// Parse `ffmpeg -f avfoundation -list_devices true -i ""`.
pub fn capture_devices() -> CaptureDevices {
    let mut d = CaptureDevices::default();
    let Some(ff) = find_tool("ffmpeg") else { return d };
    let Ok(out) = Command::new(ff).args(["-hide_banner", "-f", "avfoundation", "-list_devices", "true", "-i", ""]).output() else {
        return d;
    };
    let text = String::from_utf8_lossy(&out.stderr);
    let mut in_audio = false;
    for line in text.lines() {
        if line.contains("audio devices") {
            in_audio = true;
            continue;
        }
        let Some(rest) = line.split("] [").nth(1) else { continue };
        let Some((idx, name)) = rest.split_once("] ") else { continue };
        if in_audio {
            let _ = idx;
            d.audio.push((name.to_string(), name.to_string()));
        } else if name.starts_with("Capture screen") {
            let n: u32 = name.trim_start_matches("Capture screen ").parse().unwrap_or(0);
            d.screens.push((name.to_string(), crate::i18n::trf("Screen {}", &[&(n + 1)])));
        }
    }
    d
}

pub fn screen_permission_hint() -> String {
    crate::i18n::tr("macOS won't let TV Cast capture the screen. Open System Settings → Privacy & Security → Screen & System Audio Recording, turn on “TV Cast”, then restart the app.")
}

/// One frame of a screen: full capture size + a downscaled RGBA copy for the preview.
pub struct Frame {
    pub full_w: u32,
    pub full_h: u32,
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// Grab a single frame (also triggers / checks the Screen Recording permission).
pub fn grab_frame(video_index: &str) -> Result<Frame, String> {
    let ff = find_tool("ffmpeg").ok_or_else(|| crate::i18n::tr("ffmpeg is missing."))?;
    let mut cmd = Command::new(ff);
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-f", "avfoundation", "-capture_cursor", "1", "-pixel_format", "nv12", "-framerate", "30", "-i"])
        .arg(format!("{video_index}:none"))
        .args(["-vf", "select=gte(n\\,8)", "-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "pipe:1"]);
    let out = run_bounded(cmd, std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?;
    let err = String::from_utf8_lossy(&out.stderr);
    for l in err.lines().filter(|l| !l.contains("not linked into application")) {
        crate::log::log(format!("[preview ffmpeg] {l}"));
    }
    if out.timed_out {
        crate::log::log("[preview ffmpeg] oprit după 5 s fără cadru");
        return Err(format!("{} {}", crate::i18n::tr("The capture did not answer within 5 s."), screen_permission_hint()));
    }
    if out.stdout.is_empty() {
        return Err(screen_permission_hint().into());
    }
    let img = image::load_from_memory(&out.stdout).map_err(|e| format!("Could not read the capture: {e}"))?.to_rgba8();
    let (full_w, full_h) = img.dimensions();
    let max_w = 1200u32;
    let small = if full_w > max_w {
        image::imageops::resize(&img, max_w, full_h * max_w / full_w, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let (w, h) = small.dimensions();
    Ok(Frame { full_w, full_h, w, h, rgba: small.into_raw() })
}

// ---------------------------------------------------------------------------------------------
// ScreenCaptureKit helper (tvcast-capture)

#[derive(Clone, Debug, PartialEq)]
pub struct CaptureDisplay {
    pub id: u32,
    pub name: String,
    /// Size in points.
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CaptureWindow {
    pub id: u32,
    pub app: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    /// false = on another desktop (Space), hidden or minimized: cannot be captured live.
    pub on_screen: bool,
}

impl CaptureWindow {
    /// "App — Title" (title shortened to `max` characters).
    pub fn label(&self, max: usize) -> String {
        let t = self.title.trim();
        let t = if t.chars().count() > max { format!("{}…", t.chars().take(max).collect::<String>().trim_end()) } else { t.to_string() };
        if t.is_empty() {
            self.app.clone()
        } else {
            format!("{} — {t}", self.app)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CaptureList {
    pub displays: Vec<CaptureDisplay>,
    pub windows: Vec<CaptureWindow>,
}

/// `tvcast-capture list`: the displays and windows that can be captured.
pub fn capture_list() -> Result<CaptureList, String> {
    let helper = capture_helper().ok_or_else(|| crate::i18n::tr("The screen capture helper (tvcast-capture) is missing."))?;
    let mut cmd = Command::new(helper);
    cmd.arg("list");
    let out = run_bounded(cmd, std::time::Duration::from_secs(8)).map_err(|e| e.to_string())?;
    for l in String::from_utf8_lossy(&out.stderr).lines() {
        crate::log::log(format!("[captură] {l}"));
    }
    if out.timed_out {
        crate::log::log("[captură] tvcast-capture list oprit după 8 s");
        return Err(format!("{} {}", crate::i18n::tr("The list of screens and windows did not arrive within 8 s."), screen_permission_hint()));
    }
    let code = out.status.and_then(|s| s.code());
    let j: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|_| format!("tvcast-capture list: bad answer (code {code:?})"))?;
    if code == Some(2) || j["error"].as_str() == Some("permission") {
        return Err(screen_permission_hint().into());
    }
    if code != Some(0) {
        return Err(format!("tvcast-capture list failed (code {code:?})"));
    }
    let u = |v: &serde_json::Value| v.as_u64().unwrap_or(0) as u32;
    let st = |v: &serde_json::Value| v.as_str().unwrap_or("").to_string();
    let displays = j["displays"]
        .as_array()
        .map(|a| a.iter().map(|d| CaptureDisplay { id: u(&d["id"]), name: st(&d["name"]), width: u(&d["width"]), height: u(&d["height"]) }).collect())
        .unwrap_or_default();
    let windows = j["windows"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|w| CaptureWindow {
                    id: u(&w["id"]),
                    app: st(&w["app"]),
                    title: st(&w["title"]),
                    width: u(&w["width"]),
                    height: u(&w["height"]),
                    on_screen: w["onScreen"].as_bool().unwrap_or(true),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(CaptureList { displays, windows })
}

fn even(v: f32) -> u32 {
    ((v.max(2.0) as u32) / 2) * 2
}

/// Live capture through the helper.
/// * `low_latency`: 1280×720 / 4 Mbit/s instead of 1920×1080 / 8 Mbit/s.
/// * `crop_norm`: area of the display as a normalized rectangle (0..1); needs `display_size`
///   (the display's size in points, from `capture_list`). Ignored for windows.
pub fn capture(
    target: CaptureTarget,
    title: String,
    mac_audio: bool,
    fps: u32,
    low_latency: bool,
    crop_norm: Option<[f32; 4]>,
    display_size: Option<(u32, u32)>,
) -> Result<Media, String> {
    if capture_helper().is_none() {
        return Err(crate::i18n::tr("The screen capture helper (tvcast-capture) is missing."));
    }
    if find_tool("ffmpeg").is_none() {
        return Err(crate::i18n::tr("ffmpeg is missing, so the screen can't be mirrored."));
    }
    let (width, height) = if low_latency { (1280, 720) } else { (1920, 1080) };
    let mut source_rect = None;
    if let (CaptureTarget::Display(_), Some(n), Some((dw, dh))) = (target, crop_norm, display_size) {
        if dw >= 16 && dh >= 16 {
            // The chosen area in display points; the helper captures only it, at TV size.
            source_rect = Some(Crop::from_norm(n, dw, dh));
        }
    }
    Ok(Media {
        id: new_id(),
        title,
        kind: Kind::Video,
        mime: "video/mpeg".into(),
        source: Source::Capture { target, mac_audio, fps, width, height, low_latency, source_rect },
        duration: None,
    })
}

/// Preview frame of a display through the helper (same picture the TV gets, without the
/// TV Cast window). `full_w`/`full_h` are the display size in points.
pub fn grab_display_frame(display_id: u32, dw: u32, dh: u32) -> Result<Frame, String> {
    use std::io::Read;
    let helper = capture_helper().ok_or_else(|| crate::i18n::tr("The screen capture helper (tvcast-capture) is missing."))?;
    let w = even(dw.min(1200) as f32);
    let h = even(dh as f32 * w as f32 / dw.max(1) as f32);
    let mut child = Command::new(helper)
        .args(["stream", "--display", &display_id.to_string(), "--width", &w.to_string(), "--height", &h.to_string(), "--fps", "10"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut out = child.stdout.take().unwrap();
    let mut errp = child.stderr.take().unwrap();
    let t_err = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = errp.read_to_string(&mut s);
        s
    });
    let size = (w * h * 3 / 2) as usize;
    let (tx, rx) = std::sync::mpsc::channel();
    // Reader thread: the frames come in here; the deadline below kills the helper if they don't.
    let reader = std::thread::spawn(move || {
        let mut buf = vec![0u8; size];
        let mut got = false;
        // The helper sends black until ScreenCaptureKit delivers the first real frame.
        for _ in 0..30 {
            if out.read_exact(&mut buf).is_err() {
                break;
            }
            got = true;
            if buf[..(w * h) as usize].iter().step_by(97).any(|&y| y != 16) {
                break;
            }
        }
        let _ = tx.send(got.then_some(buf));
    });
    let res = rx.recv_timeout(std::time::Duration::from_secs(5));
    let _ = child.kill();
    let status = child.wait().ok();
    let _ = reader.join();
    let err = t_err.join().unwrap_or_default();
    for l in err.lines() {
        crate::log::log(format!("[captură previzualizare] {l}"));
    }
    match res {
        Ok(Some(buf)) => Ok(Frame { full_w: dw, full_h: dh, w, h, rgba: nv12_to_rgba(&buf, w as usize, h as usize) }),
        Err(_) => {
            crate::log::log("[captură previzualizare] oprită după 5 s fără cadru");
            Err(format!("{} {}", crate::i18n::tr("The capture did not answer within 5 s."), screen_permission_hint()))
        }
        Ok(None) => Err(if status.and_then(|s| s.code()) == Some(2) || err.contains("permisiune") {
            screen_permission_hint()
        } else {
            crate::i18n::trf("The capture did not start: {}", &[&err.lines().last().unwrap_or("-")])
        }),
    }
}

/// BT.709 video-range NV12 → RGBA.
fn nv12_to_rgba(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![255u8; w * h * 4];
    let uv = &src[w * h..];
    for y in 0..h {
        for x in 0..w {
            let yy = (src[y * w + x] as f32 - 16.0) * 1.164;
            let i = (y / 2) * w + (x / 2) * 2;
            let (u, v) = (uv[i] as f32 - 128.0, uv[i + 1] as f32 - 128.0);
            let o = (y * w + x) * 4;
            out[o] = (yy + 1.793 * v).clamp(0.0, 255.0) as u8;
            out[o + 1] = (yy - 0.213 * u - 0.533 * v).clamp(0.0, 255.0) as u8;
            out[o + 2] = (yy + 2.112 * u).clamp(0.0, 255.0) as u8;
        }
    }
    out
}

pub fn window_gone_hint() -> String {
    crate::i18n::tr("The chosen window can no longer be captured (it was closed, minimized or moved to another desktop). Refresh the list and pick again, or send the whole screen.")
}
