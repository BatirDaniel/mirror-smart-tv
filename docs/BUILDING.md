# Building TV Cast from source

## Tools

- macOS 14 or newer on Apple silicon
- Xcode or the Command Line Tools (`xcode-select --install`). Swift 6 and the macOS 26 SDK
  are needed for Liquid Glass (the app still runs on macOS 14).
- Rust: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`

## Steps

```bash
git clone https://github.com/BatirDaniel/mirror-smart-tv.git
cd mirror-smart-tv

# 1. Once: build the bundled ffmpeg from the official FFmpeg 9.1 source (LGPL, ~5 minutes).
#    It is downloaded from ffmpeg.org and checked against its SHA-256.
packaging/build_ffmpeg.sh

# 2. Build everything and install into /Applications.
./install.sh

#    …or only build the files in ./dist without installing:
./install.sh --no-install
```

`install.sh` produces:

| File | What it is |
|---|---|
| `dist/TV Cast.app` | The app |
| `dist/TVCast-<version>.dmg` | Installer: open it and drag TV Cast to Applications |
| `dist/TVCast-<version>.zip` | The same app as a ZIP archive |
| `dist/SHA256SUMS.txt` | Checksums of the DMG and the ZIP |

## Keeping permissions between builds

An ad-hoc signed app looks like a new app to macOS after every build, so Screen Recording
and firewall permissions must be given again. Create a local signing certificate once:

```bash
packaging/make_signing_cert.sh
```

`install.sh` then signs with it and the permissions stay.

## Running parts separately

```bash
cargo build --release                 # engine → target/release/tvcast
packaging/capture/build.sh            # capture helper → target/tvcast-capture
packaging/ui/build.sh                 # window → target/tvcast-ui
./target/release/tvcast discover      # use the engine from the command line
```

## Testing without a Chromecast

`packaging/fake_cast_receiver.py` simulates a Google Cast receiver on the local machine.
