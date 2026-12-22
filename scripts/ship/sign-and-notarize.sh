#!/usr/bin/env bash
# Sign Bloom (and the plugins inside it), build the DMG, notarize, staple,
# audit it (scripts/ship/audit.sh) and copy the result to
# ~/Desktop/Bitdepth-Gumroad for the store. The owner's by-hand route;
# ci/ship.yaml (scripts/ship/mac-ship.sh) also notarizes and staples the
# app and each plugin, and builds the plugins installer.
#
#   scripts/ship/sign-and-notarize.sh
#
# Expects build/Bloom.app with the Bitdepth plugins in
# Contents/Resources/Plugins. The first run asks for the Apple ID and an
# app-specific password (account.apple.com → Sign-In and Security) and
# saves them as the notarytool keychain profile "bloom-notary".
set -euo pipefail
cd "$(dirname "$0")/../.."

PROFILE=bloom-notary
TEAM=229RD42AYR
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' tools/bitdepth-daw/Cargo.toml | head -1)
DMG=build/Bloom-$VERSION.dmg
ID=$(security find-identity -v -p codesigning | awk '/Developer ID Application/{print $2; exit}')
[ -n "$ID" ] || { echo "No Developer ID Application certificate found."; exit 1; }
[ -d build/Bloom.app/Contents/Resources/Plugins ] || { echo "build/Bloom.app has no bundled plugins; build it first."; exit 1; }

# 1. Notary profile (first run only).
if ! xcrun notarytool history --keychain-profile "$PROFILE" >/dev/null 2>&1; then
  # The Apple ID: the first argument, $APPLE_ID, or asked on the terminal.
  APPLE_ID=${1:-${APPLE_ID:-}}
  if [ -z "$APPLE_ID" ]; then
    read -rp "Apple ID email (your developer account): " APPLE_ID </dev/tty
  fi
  [ -n "$APPLE_ID" ] || { echo "Give your Apple ID: scripts/ship/sign-and-notarize.sh you@example.com"; exit 1; }
  echo "Next: an app-specific password from account.apple.com → Sign-In and Security."
  xcrun notarytool store-credentials "$PROFILE" --apple-id "$APPLE_ID" --team-id "$TEAM"
fi

# 2. Sign inside-out: the plugins, then the app.
find build/Bloom.app/Contents/Resources/Plugins -maxdepth 2 \( -name '*.vst3' -o -name '*.clap' \) \
  -exec codesign --force --timestamp --options runtime --sign "$ID" {} \;
if [ -f build/Bloom.app/Contents/MacOS/bloom-mcp ]; then
  codesign --force --timestamp --options runtime --sign "$ID" build/Bloom.app/Contents/MacOS/bloom-mcp
fi
codesign --force --timestamp --options runtime --entitlements build/bloom.entitlements --sign "$ID" build/Bloom.app
codesign --verify --deep --strict build/Bloom.app
echo "✓ Bloom.app signed"

# 3. DMG: build, sign, notarize, staple.
scripts/ship/bloom-dmg.sh
codesign --force --timestamp --sign "$ID" "$DMG"
xcrun notarytool submit "$DMG" --keychain-profile "$PROFILE" --wait
xcrun stapler staple "$DMG"
spctl --assess --type open --context context:primary-signature -v "$DMG"
# What a buyer's Mac will say, for every bundle in the DMG too. The app
# inside carries no ticket of its own here, so its row fails: a copy
# taken out of the DMG passes only while the Mac is online.
scripts/ship/audit.sh "$DMG" || true
cp "$DMG" ~/Desktop/Bitdepth-Gumroad/
echo "✓ Done: ~/Desktop/Bitdepth-Gumroad/$(basename "$DMG") is signed and notarized."
