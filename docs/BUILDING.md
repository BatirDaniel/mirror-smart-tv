# Building from source

This document describes how to build TV Cast and its installer from the source code.

## Prerequisites

| Tool | Notes |
|---|---|
| macOS 14 or later on Apple silicon | Required to build and run the application. |
| Xcode or the Command Line Tools | Install with `xcode-select --install`. Swift 6 and the macOS 26 SDK are required for Liquid Glass; the resulting application still runs on macOS 14. |
| Rust toolchain | Install from [rustup.rs](https://rustup.rs). |

## Build procedure

```bash
git clone https://github.com/BatirDaniel/mirror-smart-tv.git
cd mirror-smart-tv

# Step 1 (one-time): build the bundled FFmpeg 9.1 from the official source release.
# The archive is downloaded from ffmpeg.org and verified against its SHA-256 checksum.
packaging/build_ffmpeg.sh

# Step 2: build the application and install it into /Applications.
./install.sh

# Alternatively, build the distribution files without installing:
./install.sh --no-install
```

## Build output

| File | Description |
|---|---|
| `dist/TV Cast.app` | Application bundle |
| `dist/TVCast-<version>.dmg` | Disk image installer |
| `dist/TVCast-<version>.zip` | ZIP archive of the application |
| `dist/SHA256SUMS.txt` | SHA-256 checksums of the DMG and ZIP files |

## Code signing and permissions

By default the application is signed ad hoc. macOS treats each ad hoc build as a different
application, so Screen Recording and firewall permissions must be granted again after every
build. To keep permissions across builds, create a local signing certificate once:

```bash
packaging/make_signing_cert.sh
```

`install.sh` detects the certificate and uses it automatically.

Distribution to other users without the Gatekeeper warning requires signing with an Apple
Developer ID certificate and notarization by Apple.

## Building individual components

```bash
cargo build --release                 # engine:          target/release/tvcast
packaging/capture/build.sh            # capture helper:  target/tvcast-capture
packaging/ui/build.sh                 # user interface:  target/tvcast-ui
./target/release/tvcast discover      # run the engine from the command line
```

## Testing without a Google Cast device

`packaging/fake_cast_receiver.py` simulates a Google Cast receiver on the local machine and
can be used to test the Google Cast integration without hardware.
