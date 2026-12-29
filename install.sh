#!/bin/bash
# Builds "TV Cast.app" and the distribution files:
#   dist/TV Cast.app            the app (ffmpeg, capture helper and 17 languages inside)
#   dist/TVCast-<ver>.dmg       installer: open it, drag TV Cast to Applications
#   dist/TVCast-<ver>.zip       the same app as a zip archive
# Usage:
#   ./install.sh                 build + install into /Applications on this Mac
#   ./install.sh --no-install    only build the files in ./dist
set -euo pipefail
cd "$(dirname "$0")"

APP="TV Cast"
VERSION=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
DIST="dist"
BUNDLE="$DIST/$APP.app"
FFMPEG_DIR="vendor/ffmpeg-out/bin"

echo "▸ Building the engine (Rust)…"
cargo build --release
echo "▸ Building the screen capture helper and the window (Swift)…"
packaging/capture/build.sh
packaging/ui/build.sh

echo "▸ Assembling $BUNDLE"
rm -rf "$BUNDLE"
mkdir -p "$BUNDLE/Contents/MacOS" "$BUNDLE/Contents/Resources/Licenses"
cp target/release/tvcast "$BUNDLE/Contents/MacOS/tvcast"
cp target/tvcast-capture "$BUNDLE/Contents/MacOS/tvcast-capture"
cp target/tvcast-ui "$BUNDLE/Contents/MacOS/$APP"
cp packaging/TVCast.icns "$BUNDLE/Contents/Resources/TVCast.icns"

# ffmpeg / ffprobe built from the official source (packaging/build_ffmpeg.sh), so the app
# works on Macs without Homebrew.
if [[ -x "$FFMPEG_DIR/ffmpeg" && -x "$FFMPEG_DIR/ffprobe" ]]; then
  cp "$FFMPEG_DIR/ffmpeg" "$FFMPEG_DIR/ffprobe" "$BUNDLE/Contents/MacOS/"
  cp vendor/ffmpeg-*/COPYING.LGPLv2.1 "$BUNDLE/Contents/Resources/Licenses/ffmpeg-LGPL-2.1.txt"
  cp packaging/NOTICE.txt "$BUNDLE/Contents/Resources/Licenses/NOTICE.txt"
else
  echo "⚠ ffmpeg is not bundled (run packaging/build_ffmpeg.sh); the app will need: brew install ffmpeg"
fi

# Translations: <lang>.lproj/Localizable.strings (window) + Engine.strings (engine messages).
LANGS=()
for d in packaging/i18n/*.lproj; do
  cp -R "$d" "$BUNDLE/Contents/Resources/"
  LANGS+=("$(basename "$d" .lproj)")
done
LANG_XML=$(printf '    <string>%s</string>\n' "${LANGS[@]}")

cat > "$BUNDLE/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$APP</string>
  <key>CFBundleDisplayName</key><string>$APP</string>
  <key>CFBundleIdentifier</key><string>local.tvcast.app</string>
  <key>CFBundleExecutable</key><string>$APP</string>
  <key>CFBundleIconFile</key><string>TVCast</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleLocalizations</key>
  <array>
$LANG_XML
  </array>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>LSArchitecturePriority</key><array><string>arm64</string></array>
  <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSHumanReadableCopyright</key><string>TV Cast $VERSION</string>
  <key>NSLocalNetworkUsageDescription</key><string>TV Cast finds TVs on your local network and sends them video.</string>
  <key>NSBonjourServices</key><array><string>_airplay._tcp</string><string>_googlecast._tcp</string></array>
  <key>NSScreenCaptureUsageDescription</key><string>TV Cast captures the screen to mirror it on your TV.</string>
  <key>NSMicrophoneUsageDescription</key><string>TV Cast can send the sound of an audio device (for example BlackHole) to your TV.</string>
</dict>
</plist>
PLIST
plutil -lint "$BUNDLE/Contents/Info.plist" >/dev/null

# A fixed signature keeps macOS permissions (Screen Recording, firewall) across rebuilds on this
# Mac. Create it once with packaging/make_signing_cert.sh; otherwise the app is signed ad-hoc.
IDENTITY="TV Cast Local Signing"
if security find-certificate -c "$IDENTITY" >/dev/null 2>&1 && codesign --force --deep --sign "$IDENTITY" "$BUNDLE" 2>/dev/null; then
  echo "▸ Signed with “$IDENTITY”"
else
  echo "▸ Signed ad-hoc (see packaging/make_signing_cert.sh)"
  codesign --force --deep --sign - "$BUNDLE"
fi
codesign --verify --deep --strict "$BUNDLE"
NEW_REQ=$(codesign -d -r- "$BUNDLE" 2>/dev/null | grep designated || true)
OLD_REQ=$(codesign -d -r- "/Applications/$APP.app" 2>/dev/null | grep designated || true)

echo "▸ Making the installer (DMG)"
DMG="$DIST/TVCast-$VERSION.dmg"
rm -f "$DMG" "$DIST/rw.dmg"
STAGE=$(mktemp -d)
cp -R "$BUNDLE" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
cp packaging/READ-ME-FIRST.txt "$STAGE/READ ME FIRST.txt"
mkdir -p "$STAGE/.background"
swift packaging/dmg_background.swift "$STAGE/.background/background.png" 2>/dev/null || echo "  (no DMG background)"
hdiutil create -quiet -volname "$APP" -srcfolder "$STAGE" -ov -format UDRW "$DIST/rw.dmg"
rm -rf "$STAGE"
# Window layout (icon positions + background). Needs Finder automation; skipped if refused.
MNT=$(hdiutil attach -readwrite -noverify -noautoopen "$DIST/rw.dmg" | grep -o '/Volumes/.*$' | head -1)
if [[ -n "$MNT" ]]; then
  osascript >/dev/null 2>&1 <<OSA || echo "  (Finder layout skipped: the DMG still works, just without the arrow background)"
tell application "Finder"
  tell disk "$APP"
    open
    set current view of container window to icon view
    set toolbar visible of container window to false
    set statusbar visible of container window to false
    set the bounds of container window to {200, 120, 860, 560}
    set opts to the icon view options of container window
    set arrangement of opts to not arranged
    set icon size of opts to 112
    set background picture of opts to file ".background:background.png"
    set position of item "$APP.app" of container window to {165, 200}
    set position of item "Applications" of container window to {495, 200}
    set position of item "READ ME FIRST.txt" of container window to {330, 360}
    close
    open
    update without registering applications
    delay 1
    close
  end tell
end tell
OSA
  sync
  hdiutil detach -quiet "$MNT" || hdiutil detach -force -quiet "$MNT"
fi
hdiutil convert -quiet "$DIST/rw.dmg" -format UDZO -imagekey zlib-level=9 -o "$DMG"
rm -f "$DIST/rw.dmg"

echo "▸ Making the ZIP archive"
ZIP="$DIST/TVCast-$VERSION.zip"
rm -f "$ZIP"
ZSTAGE=$(mktemp -d)
mkdir -p "$ZSTAGE/TV Cast $VERSION"
cp -R "$BUNDLE" "$ZSTAGE/TV Cast $VERSION/"
cp packaging/READ-ME-FIRST.txt "$ZSTAGE/TV Cast $VERSION/READ ME FIRST.txt"
(cd "$ZSTAGE" && ditto -c -k --sequesterRsrc --keepParent "TV Cast $VERSION" "TVCast-$VERSION.zip")
mv "$ZSTAGE/TVCast-$VERSION.zip" "$ZIP"
rm -rf "$ZSTAGE"
(cd "$DIST" && shasum -a 256 "TVCast-$VERSION.dmg" "TVCast-$VERSION.zip" > "SHA256SUMS.txt")
ls -lh "$DMG" "$ZIP" | awk '{print "  " $5 "  " $9}'

if [[ "${1:-}" != "--no-install" ]]; then
  echo "▸ Installing into /Applications"
  pkill -x tvcast 2>/dev/null || true
  pkill -x "$APP" 2>/dev/null || true
  pkill -f tvcast-capture 2>/dev/null || true
  rm -rf "/Applications/$APP.app"
  cp -R "$BUNDLE" "/Applications/"
  echo "✓ Installed: /Applications/$APP.app"

  # When the signature changed, old permission grants no longer match: clear them so macOS asks again.
  if [[ "$NEW_REQ" != "$OLD_REQ" ]]; then
    echo "▸ Signature changed: resetting old permissions (macOS will ask again)"
    tccutil reset ScreenCapture local.tvcast.app >/dev/null 2>&1 || true
    tccutil reset Microphone local.tvcast.app >/dev/null 2>&1 || true
  fi

  # The macOS firewall must let the TV connect to the app.
  FW=/usr/libexec/ApplicationFirewall/socketfilterfw
  if "$FW" --getglobalstate | grep -q "enabled"; then
    if [[ -t 0 ]]; then
      echo "▸ Allowing TV Cast in the firewall (asks for the administrator password)"
      sudo "$FW" --add "/Applications/$APP.app/Contents/MacOS/tvcast" >/dev/null
      sudo "$FW" --unblockapp "/Applications/$APP.app/Contents/MacOS/tvcast" >/dev/null
    else
      echo "⚠ Firewall is on. Run once in Terminal:"
      echo "  sudo $FW --add \"/Applications/$APP.app/Contents/MacOS/tvcast\" && sudo $FW --unblockapp \"/Applications/$APP.app/Contents/MacOS/tvcast\""
    fi
  fi
fi
