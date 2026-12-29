#!/bin/bash
# Builds the ScreenCaptureKit helper into target/tvcast-capture.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p target
swiftc -O -swift-version 5 -target arm64-apple-macos14.0 \
  -framework ScreenCaptureKit -framework CoreMedia -framework CoreVideo \
  -framework CoreGraphics -framework AppKit \
  packaging/capture/main.swift -o target/tvcast-capture
