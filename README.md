<p align="center">
  <img src="docs/images/icon.png" width="128" alt="TV Cast icon">
</p>

<h1 align="center">TV Cast: Mirror Smart TV</h1>

<p align="center">
  Send videos, music, pictures, web links and your Mac screen to almost any smart TV.<br>
  A native macOS app with about 1 second of delay, no internet needed, in 17 languages
</p>

<p align="center">
  <img src="docs/images/file-tab.png" width="24%" alt="File tab">
  <img src="docs/images/link-tab.png" width="24%" alt="Link tab">
  <img src="docs/images/screen-mirroring.png" width="24%" alt="Screen mirroring (live preview blurred)">
  <img src="docs/images/ways-to-connect.png" width="24%" alt="Ways to connect">
</p>

---

## Why this app exists

### The problem

Most homes have a smart TV that is several years old. Many of these TVs support neither
AirPlay nor Google Cast, so macOS *Screen Mirroring* cannot reach them. Showing a film,
a presentation or a web page from a Mac usually means an HDMI cable or a third-party app.

The existing apps have clear limits. Most require a paid subscription or show ads, many
work with only one TV brand, and screen mirroring typically lags 5 to 15 seconds behind
the Mac.

### The opportunity

Nearly every smart TV sold in the last decade already implements **DLNA / UPnP**, an open
standard that lets another device on the local network instruct the TV to play media from
a given address. The capability is already in the TV; it only needs a well-built sender.

### The goal

TV Cast was created to provide that sender for macOS, with four principles:

1. **Broad compatibility.** Works with DLNA TVs from Samsung, LG, Sony, Philips, Panasonic,
   Hisense, TCL and others, as well as Chromecast and Google TV devices.
2. **Low latency.** Screen mirroring with about one second of delay, measured on real
   hardware, compared with the 3 to 10 seconds typical of DLNA mirroring tools.
3. **Privacy and independence.** No account, no cloud service and no internet connection.
   All traffic stays on the local network or a direct cable.
4. **Simplicity.** A single native window: choose a file, a link or the screen, then press
   *Send to TV*.

## Features

| Feature | Description |
|---|---|
| 🎞 **Files** | Video, music and pictures. MP4/MKV/AVI with H.264 play as-is (with seeking); other formats (MOV/HEVC, WebM, FLAC, HEIC…) are converted on the fly. Drag & drop a file onto the window. |
| 🌐 **Web links** | Direct links (`.mp4`, `.m3u8`) or pages with a video (YouTube, Vimeo… through `yt-dlp`). |
| 🖥 **Screen mirroring** | The whole screen (follows you when you swipe between desktops), only part of it (drag a rectangle on the live preview), or a single window, all with the Mac's sound. |
| ⚡ **Low latency** | Hardware H.264 encoding and a stream tuned for TV players: ~1 s delay. |
| 🔌 **Many ways to connect** | Same Wi‑Fi, a network cable Mac ↔ TV, the Mac's own Wi‑Fi hotspot, adding a TV by IP address, AirPlay TVs detection, plus tips for HDMI. |
| 📺 **Playback control** | Pause, seek, stop and the TV's volume from the Mac. |
| 🌍 **17 languages** | English, Română, 한국어, Italiano, Русский, Español, Français, Deutsch, Українська, Polski, 日本語, 简体中文, Português, Türkçe, Nederlands, Magyar, العربية. |
| 🍏 **Native design** | SwiftUI with Liquid Glass on macOS 26, classic translucent materials on macOS 14 and 15. |

## Requirements

- A Mac with **Apple silicon** (M1 or newer).
- **macOS 14 Sonoma** or newer.
- A smart TV with **DLNA / UPnP** ("media renderer", "DLNA", "Media sharing" in the TV's
  settings) or a **Chromecast / Google TV**.

## Install (2 minutes)

1. **Download** `TVCast-1.0.0.dmg` from the
   [Releases page](https://github.com/BatirDaniel/mirror-smart-tv/releases/latest).
2. **Open** the DMG and **drag TV Cast onto Applications**.
3. **Open TV Cast** from Applications.
4. **The first time only**, macOS says the app can't be checked, because it is not from the
   App Store. Open **System Settings → Privacy & Security**, scroll down and click
   **Open Anyway** next to TV Cast, then confirm.
5. **Allow** what TV Cast asks for:
   - **Local Network**, to find the TV.
   - **Incoming connections** (firewall), so the TV can download the video from your Mac.
   - **Screen & System Audio Recording**, only needed for screen mirroring. After turning
     it on, quit TV Cast (⌘Q) and open it again.

That's it. Everything TV Cast needs (including ffmpeg) is inside the app.

> Optional: to play videos from web pages such as YouTube, install
> [yt-dlp](https://github.com/yt-dlp/yt-dlp): `brew install yt-dlp`.

## How to use

<p align="center"><img src="docs/images/screen-mirroring.png" width="45%" alt="Screen tab with live preview"><br>
<sub>Screen tab: the live preview of your desktop (blurred here for privacy).</sub></p>

1. **Turn the TV on.** TV Cast finds it automatically and shows it at the top of the window.
   If you have several TVs, pick one from the list.
2. Choose what to send:
   - **File**: drag a video, song or picture onto the window (or click to choose one).
   - **Link**: paste a video link.
   - **Screen**: *Whole screen* or *One window*. On the live preview you can drag a
     rectangle to send only that part of the screen.
3. Press **Send to TV** / **Start mirroring**. Use the *Now on TV* card to pause, seek, stop
   or change the TV volume.

### The TV is not found?

Click the **Ways to connect** button (next to the TV list):

| Way | What to do |
|---|---|
| **Same Wi‑Fi** | Put the Mac and the TV on the same router. No internet needed. |
| **Network cable** | Connect the TV's LAN port to the Mac (USB‑C Ethernet adapter) and turn on *Internet Sharing* for the Ethernet port. No router needed. |
| **The Mac's own Wi‑Fi** | Turn on *Internet Sharing* to Wi‑Fi, then connect the TV to the Mac's network. |
| **By IP address** | Type the address shown in the TV's network settings (helps on guest networks and hotspots). |
| **AirPlay TVs** | Use macOS *Screen Mirroring*. TV Cast lists the AirPlay TVs it sees. |
| **HDMI cable** | Zero delay: the TV becomes a second display. |

Also make sure DLNA is enabled on the TV (often called *DLNA*, *Media sharing*,
*AllShare*, *SmartShare* or *Media renderer*).

## How it works

```
 ┌──────────────── Mac ────────────────┐                   ┌──── TV ────┐
 │ SwiftUI window  ⇄  Rust engine      │  1. SSDP / mDNS   │            │
 │  (TV Cast)        (tvcast)          │ ────────────────▶ │  "who's    │
 │                    │  HTTP server   │  2. SOAP / Cast:  │   there?"  │
 │ ScreenCaptureKit ─▶│  + ffmpeg      │ ────────────────▶ │  "play     │
 │  helper (frames,   │  (H.264/AAC)   │     this URL"     │   this"    │
 │  Mac sound)        ▼                │  3. HTTP stream   │            │
 │              video on :port  ◀──────┼────────────────── │ downloads  │
 └─────────────────────────────────────┘                   └────────────┘
```

1. **Discovery**: SSDP multicast for DLNA TVs, mDNS (`_googlecast._tcp`) for Cast devices,
   plus direct probing for TVs added by IP.
2. **Control**: UPnP AVTransport / RenderingControl over SOAP (`SetAVTransportURI`, `Play`,
   `Seek`, `SetVolume`…), or the Cast V2 protocol for Chromecast.
3. **Media**: a small HTTP server on the Mac. Files are served with byte-range support;
   everything else goes through ffmpeg: MPEG‑TS (H.264 + AAC) for DLNA, HLS for Cast.
4. **Screen**: a Swift helper uses ScreenCaptureKit for the display, an area or one window
   and the system sound, and pipes raw frames into ffmpeg's hardware (VideoToolbox) encoder.

**Why ~1 second?** Many TVs only start playing after they buffer about 2 to 3 MB, and they
stay that far behind. A still desktop produces very little data, so TVs waited ~11 s.
TV Cast encodes every frame as a keyframe at ~15 Mbit/s, which fills the TV's buffer in
under two seconds. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for details.

## Command line

The engine also works from Terminal:

```bash
TVCAST="/Applications/TV Cast.app/Contents/MacOS/tvcast"
"$TVCAST" discover                         # list the TVs
"$TVCAST" cast ~/Movies/film.mkv           # play a file
"$TVCAST" cast screen --mac-audio          # mirror the screen with sound
"$TVCAST" windows                          # list windows, then:
"$TVCAST" cast --window 1234 screen        # send one window
"$TVCAST" stop
```

Run `"$TVCAST" --help` for every option.

## Build from source

See [docs/BUILDING.md](docs/BUILDING.md). In short:

```bash
git clone https://github.com/BatirDaniel/mirror-smart-tv.git
cd mirror-smart-tv
packaging/build_ffmpeg.sh        # once: builds the bundled LGPL ffmpeg
./install.sh                     # builds the app, DMG and ZIP, installs into /Applications
```

## Project layout

| Path | What it is |
|---|---|
| `src/` | Rust engine: discovery (`dlna.rs`, `cast.rs`), media server (`server.rs`), formats and ffmpeg (`media.rs`), sessions, translations, the JSON bridge to the window (`uiserver.rs`) |
| `packaging/ui/` | SwiftUI window (`App.swift`, `Engine.swift`) |
| `packaging/capture/` | ScreenCaptureKit helper (`tvcast-capture`) |
| `packaging/i18n/` | Translations (`<lang>.lproj/*.strings`, English is the key) |
| `packaging/` | Icon, DMG background, ffmpeg build script, notices |
| `install.sh` | Builds `TV Cast.app`, the DMG installer and the ZIP |
| `docs/` | Architecture, building, screenshots |

## Troubleshooting

- **"The TV got the command but could not fetch the video"**: the macOS firewall blocks
  TV Cast: *System Settings → Network → Firewall → Options → TV Cast → Allow incoming
  connections*.
- **"Permission needed" on the Screen tab**: turn on TV Cast in *System Settings → Privacy &
  Security → Screen & System Audio Recording*, then restart the app.
- **The TV shows "file not supported"**: turn on *Always convert*.
- **A window can't be sent**: windows on another desktop or minimized can't be captured;
  use *Whole screen*.
- **Log file**: `~/Library/Logs/TVCast.log` (button at the bottom of the window).

## License

TV Cast is released under the [MIT License](LICENSE).

## Third-party software

TV Cast bundles [FFmpeg](https://ffmpeg.org) 9.1, built from the official source in an LGPL
configuration (see `packaging/NOTICE.txt` and `packaging/build_ffmpeg.sh`).
