#!/usr/bin/env bash
# Build Bloom, the Bitdepth DAW, as a macOS app: build/Bloom.app (release,
# ad-hoc signed, with the microphone usage description macOS asks for
# before an app may record).
#
#   scripts/bundle-bitdepth-app.sh            # → build/Bloom.app
#   scripts/bundle-bitdepth-app.sh --open     # … and launch it
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release -q -p bitdepth-daw
APP=build/Bloom.app
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' tools/bitdepth-daw/Cargo.toml | head -1)
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
# With no arguments (as Finder and the Dock launch it) it opens the studio.
cp target/release/bitdepth "$APP/Contents/MacOS/Bloom"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Bloom</string>
  <key>CFBundleDisplayName</key><string>Bloom</string>
  <key>CFBundleIdentifier</key><string>audio.bitdepth.bloom</string>
  <key>CFBundleExecutable</key><string>Bloom</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Bloom records audio from your inputs.</string>
</dict>
</plist>
PLIST
# Sign with the machine's Developer ID when one is configured
# (STAVE_SIGN_IDENTITY in the local configuration): macOS keeps the
# microphone permission across rebuilds only for a stable signature; an
# ad-hoc one asks again after every build.
source "$(dirname "$0")/lib/config.sh"
stave_config_load "$(cd "$(dirname "$0")/.." && pwd)"
codesign --sign "${STAVE_SIGN_IDENTITY:--}" --force --deep --timestamp=none "$APP"
codesign --verify --deep "$APP"
echo "$APP"
if [[ "${1:-}" == "--open" ]]; then open "$APP"; fi
