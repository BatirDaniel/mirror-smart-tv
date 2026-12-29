# Architecture

TV Cast is three programs inside one app bundle (`TV Cast.app/Contents/MacOS/`):

| Program | Language | Role |
|---|---|---|
| `TV Cast` | Swift / SwiftUI | The window. Starts the engine and talks to it with JSON lines over stdin/stdout. |
| `tvcast` | Rust | The engine: finds TVs, controls them, serves the media, runs ffmpeg. Also a command-line tool. |
| `tvcast-capture` | Swift | ScreenCaptureKit helper: captures a display, an area or one window plus the system sound. |
| `ffmpeg`, `ffprobe` | C | FFmpeg 9.1 (LGPL build): probing, conversion, H.264/AAC encoding. |

## 1. Finding TVs (`src/dlna.rs`, `src/cast.rs`)

- **DLNA / UPnP**: an SSDP `M-SEARCH` is multicast to `239.255.255.250:1900` on every network
  interface (including link-local `169.254.x.x`, used by a direct cable). TVs answer with the
  URL of their device description; TV Cast reads it and keeps devices that have an
  `AVTransport` service (a "media renderer").
- Old TVs answer SSDP unreliably, so the search repeats a few times and devices are cached
  by their UDN (the TV's UPnP port changes between sessions, the UDN does not).
- **Added by IP**: unicast M-SEARCH to the TV's address, then a short port scan for its UPnP
  web server (LG picks a random port between 1024 and 2048), then well-known description URLs.
- **Google Cast**: mDNS browse for `_googlecast._tcp`.

## 2. Controlling the TV

- **DLNA**: SOAP requests to the TV's `AVTransport` and `RenderingControl` services:
  `SetAVTransportURI` (with DIDL-Lite metadata, which many TVs require), `Play`, `Pause`,
  `Seek`, `Stop`, `GetPositionInfo`, `GetTransportInfo`, `SetVolume`.
- **Cast V2**: TLS to port 8009, length-prefixed protobuf `CastMessage` frames with JSON
  payloads; TV Cast launches the Default Media Receiver and sends `LOAD`/`PLAY`/`SEEK`…

## 3. Serving media (`src/server.rs`, `src/media.rs`)

The TV pulls the media from a small HTTP server on the Mac:

| Source | What the TV gets |
|---|---|
| A file the TV can play (H.264 MP4/MKV/AVI, MP3, JPEG) | The file itself, with HTTP Range support (seeking works natively). |
| Any other file or a web link | ffmpeg output: MPEG‑TS with H.264 + AAC (DLNA) or HLS (Cast); audio as LPCM. Seeking restarts ffmpeg at the new time. |
| Screen / area / window | `tvcast-capture` → raw NV12 frames (+ float PCM sound through a FIFO) → ffmpeg `h264_videotoolbox` → MPEG‑TS. |

DLNA headers (`contentFeatures.dlna.org`, `transferMode.dlna.org`) tell the TV whether the
stream is seekable and live.

## 4. Why mirroring has only ~1 s of delay

Measured on an LG NetCast TV with `tvcast cast screen --measure`:

| Setting | TV started after | Steady delay |
|---|---|---|
| Normal encoding (keyframe every 2 s, ~1 Mbit/s for a still desktop) | 10.7 s | ~11 s |
| Same, padded to 16 Mbit/s with null packets | 10.8 s | ~10 s |
| Keyframe every 0.5 s | 6.8 s | ~7 s |
| **Every frame a keyframe, ~15 Mbit/s** | **1.7 s** | **~1 s** |

The TV starts playing only after it has buffered a certain amount of *real* audio/video data
(about 2.4 MB), or after a ~11 s timeout, and it then stays that far behind the live edge.
Padding does not count. Encoding every frame as a keyframe at a high bitrate fills the buffer
in under two seconds, so the delay drops to about one second.

## 5. Window ⇄ engine protocol (`src/uiserver.rs`)

`tvcast ui-server` reads one JSON command per line on stdin (`discover`, `cast`, `pause`,
`seek`, `volume`, `add_device`, `capture_list`…) and writes events on stdout (`devices`,
`status`, `session`, `capture`, `network`…). The window passes its language in
`TVCAST_LANG`, so engine messages appear in the same language.

## 6. Translations

English text is the key everywhere. The window uses `Localizable.strings`, the engine uses
`Engine.strings` (with `{}` placeholders), both in `packaging/i18n/<lang>.lproj/`.
To add a language, copy `en.lproj`, translate the right-hand side of every line, and run
`./install.sh`.
