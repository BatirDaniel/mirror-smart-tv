#!/bin/bash
# Builds the minimal LGPL ffmpeg/ffprobe bundled in TV Cast from the official FFmpeg source.
# Only macOS system frameworks are used (VideoToolbox, AudioToolbox, AVFoundation, SecureTransport),
# no GPL or third-party libraries. Output: vendor/ffmpeg-out/bin/{ffmpeg,ffprobe}
set -euo pipefail
cd "$(dirname "$0")/.."
VER="${FFMPEG_VERSION:-9.1}"
SHA256="${FFMPEG_SHA256:-1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433}"
mkdir -p vendor && cd vendor
[[ -f "ffmpeg-$VER.tar.xz" ]] || curl -fLO "https://ffmpeg.org/releases/ffmpeg-$VER.tar.xz"
echo "$SHA256  ffmpeg-$VER.tar.xz" | shasum -a 256 -c -
rm -rf "ffmpeg-$VER" && tar xf "ffmpeg-$VER.tar.xz"
cd "ffmpeg-$VER"
./configure --prefix="$PWD/../ffmpeg-out" \
  --disable-autodetect --enable-videotoolbox --enable-audiotoolbox --enable-avfoundation \
  --enable-securetransport --enable-zlib --enable-bzlib --enable-pthreads \
  --disable-ffplay --disable-doc --disable-debug --arch=arm64 \
  --extra-cflags="-mmacosx-version-min=14.0" --extra-ldflags="-mmacosx-version-min=14.0"
make -j"$(sysctl -n hw.ncpu)"
make install
echo "✓ $(../ffmpeg-out/bin/ffmpeg -version | head -1)"
