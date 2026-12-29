<p align="center">
  <img src="docs/images/icon.png" width="128" alt="TV Cast icon">
</p>

<h1 align="center">TV Cast</h1>

<p align="center">
  A native macOS application for streaming media and mirroring the screen to smart TVs<br>
  over DLNA/UPnP and Google Cast, with approximately one second of latency.
</p>

<p align="center">
  <img src="docs/images/file-tab.png" width="24%" alt="File tab">
  <img src="docs/images/link-tab.png" width="24%" alt="Link tab">
  <img src="docs/images/screen-mirroring.png" width="24%" alt="Screen mirroring (live preview blurred)">
  <img src="docs/images/ways-to-connect.png" width="24%" alt="Ways to connect">
</p>

---

## Purpose

### Background

Most homes have a smart TV that is several years old. Many of these TVs support neither
AirPlay nor Google Cast, so macOS *Screen Mirroring* cannot reach them. Showing a film,
a presentation or a web page from a Mac usually means an HDMI cable or a third-party app.

The existing apps have clear limits. Most require a paid subscription or show ads, many
work with only one TV brand, and screen mirroring typically lags 5 to 15 seconds behind
the Mac.

### Approach

Nearly every smart TV sold in the last decade already implements **DLNA / UPnP**, an open
standard that lets another device on the local network instruct the TV to play media from
a given address. The capability is already in the TV; it only needs a well-built sender.

### Objectives

TV Cast provides that sender for macOS, built around four objectives:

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
| **Media files** | Plays video, audio and images. H.264 content in MP4, MKV or AVI is streamed unchanged with native seeking; other formats (HEVC, VP9/WebM, FLAC, HEIC and others) are transcoded in real time. Files can be dropped directly onto the window. |
| **Web content** | Accepts direct media URLs (`.mp4`, `.m3u8`) and, with `yt-dlp` installed, pages from services such as YouTube and Vimeo. |
| **Screen mirroring** | Mirrors an entire display, a selected region or a single application window, including system audio. Display mirroring follows the active desktop when switching Spaces. |
| **Low latency** | Hardware H.264 encoding (VideoToolbox) with a stream profile tuned for TV media players, resulting in approximately one second of end-to-end delay. |
| **Connectivity** | Supports a shared Wi‑Fi network, a direct Ethernet connection, the Mac's Internet Sharing hotspot and manual registration of a TV by IP address. AirPlay receivers on the network are also listed. |
| **Playback control** | Pause, resume, seek, stop and TV volume control from the Mac. |
| **Localization** | Available in 17 languages: English, Romanian, Korean, Italian, Russian, Spanish, French, German, Ukrainian, Polish, Japanese, Simplified Chinese, Portuguese, Turkish, Dutch, Hungarian and Arabic. |
| **Native interface** | Built with SwiftUI. Uses Liquid Glass on macOS 26 and standard system materials on macOS 14 and 15. |

## System requirements

| Component | Requirement |
|---|---|
| Computer | Mac with Apple silicon (M1 or later) |
| Operating system | macOS 14 Sonoma or later |
| Television | A smart TV with DLNA/UPnP media renderer support, or a Chromecast / Google TV device |
| Network | The Mac and the TV must be able to reach each other (same network, direct cable or Mac hotspot). An internet connection is not required. |

## Installation

1. Download `TVCast-1.0.0.dmg` from the
   [latest release](https://github.com/BatirDaniel/mirror-smart-tv/releases/latest).
2. Open the disk image and drag **TV Cast** into the **Applications** folder.
3. Launch **TV Cast** from the Applications folder.
4. On first launch, macOS may block the application because it is not distributed through
   the App Store. Open **System Settings → Privacy & Security**, locate the message about
   TV Cast and select **Open Anyway**. This step is required only once.
5. Grant the permissions requested by the application:

   | Permission | Purpose |
   |---|---|
   | Local Network | Discovering TVs on the network |
   | Incoming connections (firewall) | Allowing the TV to retrieve the media stream from the Mac |
   | Screen & System Audio Recording | Screen mirroring only. Restart TV Cast after granting it. |

All runtime dependencies, including FFmpeg, are bundled with the application.

> **Optional:** playback of web pages such as YouTube requires
> [yt-dlp](https://github.com/yt-dlp/yt-dlp), which can be installed with `brew install yt-dlp`.

## Usage

<p align="center"><img src="docs/images/screen-mirroring.png" width="45%" alt="Screen tab with live preview"><br>
<sub>The Screen tab with its live preview (blurred in this image for privacy).</sub></p>

1. **Select a TV.** Switch the TV on. TV Cast discovers compatible devices automatically and
   lists them at the top of the window.
2. **Select a source.**
   - **File:** drag a media file onto the window or click to browse.
   - **Link:** enter a media URL.
   - **Screen:** choose *Whole screen* or *One window*. To mirror only part of the display,
     drag a rectangle over the live preview.
3. **Start playback** with **Send to TV** or **Start mirroring**. The *Now on TV* panel
   provides pause, seek, stop and volume controls.

### Connection options

If a TV is not discovered automatically, open **Ways to connect** next to the device list.

| Method | Configuration |
|---|---|
| Shared Wi‑Fi | Connect the Mac and the TV to the same router. |
| Direct Ethernet | Connect the TV's LAN port to the Mac through a USB‑C Ethernet adapter and enable *Internet Sharing* for that port. No router is required. |
| Mac hotspot | Enable *Internet Sharing* over Wi‑Fi and connect the TV to the network created by the Mac. |
| Manual IP address | Enter the address shown in the TV's network settings. Useful on guest networks and hotspots that block discovery. |
| AirPlay | For AirPlay-capable TVs, macOS *Screen Mirroring* can be used directly. TV Cast lists the AirPlay receivers it detects. |
| HDMI | A USB‑C to HDMI cable provides zero latency, with the TV acting as an external display. |

Ensure that media sharing is enabled on the TV. Manufacturers use names such as *DLNA*,
*Media sharing*, *AllShare*, *SmartShare* or *Media renderer*.

## Technical overview

```
 ┌──────────────── Mac ────────────────┐                   ┌──── TV ────┐
 │ SwiftUI interface ⇄ Rust engine     │  1. Discovery     │            │
 │  (TV Cast)          (tvcast)        │ ────────────────▶ │            │
 │                     │ HTTP server   │  2. Control       │   Media    │
 │ ScreenCaptureKit ──▶│ + FFmpeg      │ ────────────────▶ │  renderer  │
 │ helper (video,      │ (H.264/AAC)   │                   │            │
 │ system audio)       ▼               │  3. Media stream  │            │
 │              HTTP media endpoint ◀──┼────────────────── │            │
 └─────────────────────────────────────┘                   └────────────┘
```

| Stage | Implementation |
|---|---|
| Discovery | SSDP multicast for DLNA renderers, mDNS (`_googlecast._tcp`) for Google Cast devices, and direct probing for TVs registered by IP address. |
| Control | UPnP AVTransport and RenderingControl over SOAP (`SetAVTransportURI`, `Play`, `Seek`, `SetVolume`), or the Cast V2 protocol for Google Cast devices. |
| Delivery | An embedded HTTP server. Compatible files are served with byte-range support; other content is transcoded by FFmpeg to MPEG‑TS (H.264 and AAC) for DLNA, or to HLS for Google Cast. |
| Capture | A Swift helper based on ScreenCaptureKit captures the display, a region or a window together with system audio, and passes raw frames to the VideoToolbox hardware encoder. |

**Latency.** Many TV media players begin playback only after buffering a fixed amount of
media data (about 2 to 3 MB) and remain that far behind the live signal. A largely static
desktop produces little data, which caused initial delays of around 11 seconds. TV Cast
encodes every frame as a keyframe at approximately 15 Mbit/s, so the buffer fills in under
two seconds. Measurements and further details are available in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Command-line interface

The engine can also be used from Terminal:

```bash
TVCAST="/Applications/TV Cast.app/Contents/MacOS/tvcast"
"$TVCAST" discover                         # list available TVs
"$TVCAST" cast ~/Movies/film.mkv           # play a file
"$TVCAST" cast screen --mac-audio          # mirror the screen with system audio
"$TVCAST" windows                          # list capturable displays and windows
"$TVCAST" cast --window 1234 screen        # mirror a single window
"$TVCAST" stop                             # stop playback
```

Run `"$TVCAST" --help` for the complete list of options.

## Building from source

Complete instructions are provided in [docs/BUILDING.md](docs/BUILDING.md).

```bash
git clone https://github.com/BatirDaniel/mirror-smart-tv.git
cd mirror-smart-tv
packaging/build_ffmpeg.sh        # one-time build of the bundled LGPL FFmpeg
./install.sh                     # builds the app, DMG and ZIP, and installs into /Applications
```

## Repository structure

| Path | Contents |
|---|---|
| `src/` | Rust engine: device discovery (`dlna.rs`, `cast.rs`), media server (`server.rs`), format handling and FFmpeg integration (`media.rs`), session management, localization and the interface bridge (`uiserver.rs`) |
| `packaging/ui/` | SwiftUI user interface (`App.swift`, `Engine.swift`) |
| `packaging/capture/` | ScreenCaptureKit capture helper (`tvcast-capture`) |
| `packaging/i18n/` | Localization files (`<lang>.lproj/*.strings`, keyed by the English text) |
| `packaging/` | Application icon, installer background, FFmpeg build script and third-party notices |
| `install.sh` | Build script for the application bundle, the DMG installer and the ZIP archive |
| `docs/` | Architecture, build documentation and screenshots |

## Troubleshooting

| Symptom | Resolution |
|---|---|
| "The TV got the command but could not fetch the video" | The macOS firewall is blocking TV Cast. Open *System Settings → Network → Firewall → Options* and allow incoming connections for TV Cast. |
| "Permission needed" on the Screen tab | Enable TV Cast in *System Settings → Privacy & Security → Screen & System Audio Recording*, then restart the application. |
| The TV reports an unsupported file | Enable *Always convert* to transcode the file before streaming. |
| A window cannot be mirrored | Windows that are minimized or located on another desktop cannot be captured. Use *Whole screen* instead. |
| Other issues | Review the log at `~/Library/Logs/TVCast.log`, available from the button at the bottom of the window. |

## License

TV Cast is released under the [MIT License](LICENSE).

## Third-party software

TV Cast includes [FFmpeg](https://ffmpeg.org) 9.1, built from the official source release in
an LGPL configuration. See `packaging/NOTICE.txt` and `packaging/build_ffmpeg.sh` for details.
