# Architecture

This document describes the internal design of TV Cast: its components, how devices are
discovered and controlled, how media is delivered, and how screen mirroring achieves low
latency.

## 1. Components

The application bundle (`TV Cast.app/Contents/MacOS/`) contains the following executables:

| Executable | Language | Responsibility |
|---|---|---|
| `TV Cast` | Swift (SwiftUI) | User interface. Launches the engine and communicates with it through JSON messages over standard input and output. |
| `tvcast` | Rust | Core engine: device discovery and control, the HTTP media server and FFmpeg process management. Also available as a command-line tool. |
| `tvcast-capture` | Swift | Capture helper based on ScreenCaptureKit. Captures a display, a region or a window, together with system audio. |
| `ffmpeg`, `ffprobe` | C | FFmpeg 9.1 (LGPL build), used for media analysis, transcoding and H.264/AAC encoding. |

## 2. Device discovery

Implemented in `src/dlna.rs` and `src/cast.rs`.

| Method | Description |
|---|---|
| SSDP (DLNA/UPnP) | An `M-SEARCH` request is sent to the multicast group `239.255.255.250:1900` on every active network interface, including link-local addresses (`169.254.0.0/16`) used by direct Ethernet connections. Responding devices provide the URL of their device description; devices exposing an `AVTransport` service are treated as media renderers. |
| Device cache | Some TVs respond to SSDP inconsistently, so requests are repeated and known devices are cached by their UDN. The UDN is stable, whereas the UPnP port may change between TV sessions. |
| Manual registration | For a TV registered by IP address, the engine sends a unicast `M-SEARCH`, then scans the address for its UPnP web server (some LG models select a random port between 1024 and 2048), and finally tries well-known description URLs. |
| mDNS (Google Cast) | Browses the `_googlecast._tcp` service type. |

## 3. Device control

| Protocol | Operations |
|---|---|
| UPnP (DLNA) | SOAP requests to the `AVTransport` and `RenderingControl` services: `SetAVTransportURI` (with DIDL-Lite metadata, which many TVs require), `Play`, `Pause`, `Seek`, `Stop`, `GetPositionInfo`, `GetTransportInfo` and `SetVolume`. |
| Cast V2 (Google Cast) | A TLS connection to port 8009 carrying length-prefixed protobuf `CastMessage` frames with JSON payloads. The engine launches the Default Media Receiver and issues `LOAD`, `PLAY`, `PAUSE`, `SEEK` and volume commands. |

## 4. Media delivery

Implemented in `src/server.rs` and `src/media.rs`. The TV retrieves media from an HTTP server
embedded in the engine.

| Source | Delivered stream |
|---|---|
| File in a format supported by the TV (H.264 in MP4/MKV/AVI, MP3, JPEG) | The original file, served with HTTP byte-range support so that the TV can seek natively. |
| Other files and web content | FFmpeg output: MPEG‑TS with H.264 video and AAC audio for DLNA, or HLS for Google Cast. Audio-only content is delivered as LPCM. Seeking restarts the transcoder at the requested position. |
| Display, region or window | `tvcast-capture` produces raw NV12 frames and 32-bit float PCM audio (through a named pipe). FFmpeg encodes them with `h264_videotoolbox` and multiplexes them into MPEG‑TS. |

DLNA response headers (`contentFeatures.dlna.org`, `transferMode.dlna.org`) indicate to the
TV whether a stream is seekable or live.

## 5. Latency optimization

The following measurements were taken on an LG NetCast 4.0 TV using
`tvcast cast screen --measure`:

| Encoder configuration | Time to playback | Steady-state delay |
|---|---|---|
| Keyframe every 2 s, approximately 1 Mbit/s for a static desktop | 10.7 s | approx. 11 s |
| Same configuration, padded to 16 Mbit/s with null packets | 10.8 s | approx. 10 s |
| Keyframe every 0.5 s | 6.8 s | approx. 7 s |
| **Every frame encoded as a keyframe, approximately 15 Mbit/s** | **1.7 s** | **approx. 1 s** |

The TV's media player starts playback only after it has buffered a certain amount of actual
audio and video data (about 2.4 MB), or after a timeout of approximately 11 seconds, and then
remains that far behind the live signal. Padding data does not count towards this buffer.
Encoding every frame as a keyframe at a high bitrate fills the buffer in under two seconds,
which reduces the steady-state delay to approximately one second.

## 6. Interface protocol

Implemented in `src/uiserver.rs`. The command `tvcast ui-server` reads one JSON command per
line from standard input and writes JSON events to standard output.

| Direction | Messages |
|---|---|
| Commands | `discover`, `cast`, `pause`, `resume`, `seek`, `stop`, `volume`, `add_device`, `capture_list`, `network` |
| Events | `devices`, `status`, `session`, `capture`, `network`, `tools`, `selected` |

The user interface passes its active language to the engine through the `TVCAST_LANG`
environment variable, so that engine messages are displayed in the same language.

## 7. Localization

The English text serves as the localization key throughout the project. The user interface
reads `Localizable.strings` and the engine reads `Engine.strings` (with `{}` placeholders),
both located in `packaging/i18n/<language>.lproj/`.

To add a language, copy `en.lproj` to a new `<language>.lproj` directory, translate the value
of every entry and rebuild the application with `./install.sh`.
