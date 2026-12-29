#!/bin/bash
# Builds the native SwiftUI window (TV Cast UI) into target/tvcast-ui.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p target
swiftc -O -swift-version 5 -parse-as-library -target arm64-apple-macos14.0 \
  -framework SwiftUI -framework AppKit -framework ScreenCaptureKit \
  packaging/ui/App.swift packaging/ui/Engine.swift -o target/tvcast-ui
