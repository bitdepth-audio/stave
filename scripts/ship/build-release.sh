#!/usr/bin/env bash
# Build the release Bloom.app (build/Bloom.app): the app from
# scripts/bundle-bitdepth-app.sh, with symbols kept (so crash-report
# backtraces name functions), the MCP server (Contents/MacOS/bloom-mcp,
# docs/mcp.md), the release Info.plist and the generated app icon, then
# signed and checked.
#
#   scripts/ship/build-release.sh [--dry-run] [--appcast URL]
#
# --appcast sets the update feed the app reads (default
# $BITDEPTH_APPCAST_URL, else https://bitdepth.audio/appcast.json).
# Signing is ad hoc until a Developer ID is set up (docs/shipping.md).
set -euo pipefail
source "$(dirname "$0")/lib.sh"

APPCAST=${BITDEPTH_APPCAST_URL:-https://bitdepth.audio/appcast.json}
while (( $# )); do
  case "$1" in
    --dry-run) DRY_RUN=1 ;;
    --appcast) APPCAST=${2:?--appcast needs a URL}; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done
# The build number: commits on this branch, so it only rises.
BUILD=$(git rev-list --count HEAD)
MIN_MACOS=11.0

echo "Bloom $VERSION (build $BUILD), macOS $MIN_MACOS+, updates from $APPCAST"
run env CARGO_PROFILE_RELEASE_STRIP=none MACOSX_DEPLOYMENT_TARGET=$MIN_MACOS scripts/bundle-bitdepth-app.sh

# The MCP server (docs/mcp.md), beside the app's binary: it starts this
# app headless when Bloom is not open.
run env CARGO_PROFILE_RELEASE_STRIP=none MACOSX_DEPLOYMENT_TARGET=$MIN_MACOS cargo build --release -q -p bloom-mcp
run cp target/release/bloom-mcp "$APP/Contents/MacOS/bloom-mcp"

# The icon: every size macOS asks for, drawn at that size.
art_tool
ICONSET=$OUT/Bloom.iconset
run rm -rf "$ICONSET"
run mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
  run "$OUT/art" icon "$ICONSET/icon_${s}x${s}.png" $s
  run "$OUT/art" icon "$ICONSET/icon_${s}x${s}@2x.png" $((s * 2))
done
run iconutil --convert icns --output "$APP/Contents/Resources/Bloom.icns" "$ICONSET"

write "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Bloom</string>
  <key>CFBundleDisplayName</key><string>Bloom</string>
  <key>CFBundleIdentifier</key><string>audio.bitdepth.bloom</string>
  <key>CFBundleExecutable</key><string>Bloom</string>
  <key>CFBundleIconFile</key><string>Bloom</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${BUILD}</string>
  <key>LSMinimumSystemVersion</key><string>${MIN_MACOS}</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.music</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Bloom records audio from your audio interface's inputs.</string>
  <key>NSHumanReadableCopyright</key><string>© $(date +%Y) Bitdepth Audio</string>
  <key>BitdepthAppcastURL</key><string>${APPCAST}</string>
</dict>
</plist>
PLIST
run plutil -lint "$APP/Contents/Info.plist"

# Signing. Ad hoc for now; the Developer ID signature (hardened runtime,
# secure timestamp, entitlements) replaces this line: docs/shipping.md.
run codesign --sign - --force --deep --timestamp=none "$APP"
run codesign --verify --deep --strict "$APP"
echo "$APP"
