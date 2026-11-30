#!/usr/bin/env bash
# Build build/Bloom.app with the Bitdepth plugins inside
# (Contents/Resources/Plugins, installed by Bloom at launch) and sign it,
# plugins first, with this Mac's Developer ID Application identity
# (hardened runtime, secure timestamp, build/bloom.entitlements).
#
#   scripts/ship/bloom-signed-app.sh           # → build/Bloom.app (signed)
#   scripts/ship/bloom-signed-app.sh --dmg     # … and build/Bloom-<version>-unstable.dmg (signed)
set -euo pipefail
cd "$(dirname "$0")/../.."

APP=build/Bloom.app
PLUGINS=$HOME/Library/Audio/Plug-Ins
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' tools/bitdepth-daw/Cargo.toml | head -1)
ID=$(security find-identity -v -p codesigning | awk '/Developer ID Application/{print $2; exit}')
[ -n "$ID" ] || { echo "No Developer ID Application certificate found." >&2; exit 1; }

scripts/ship/build-release.sh >/dev/null

# Every Bitdepth plugin that has source in stave-plugins rides inside the app.
for kind in VST3 CLAP; do
  ext=$(echo "$kind" | tr '[:upper:]' '[:lower:]')
  mkdir -p "$APP/Contents/Resources/Plugins/$kind"
  for b in "$PLUGINS/$kind"/Bitdepth*."$ext"; do
    name=$(basename "$b" ".$ext")
    slug=$(echo "${name#Bitdepth}" | sed 's/MultibandComp/multiband-comp/' | tr '[:upper:]' '[:lower:]')
    [ -d "$HOME/projects/stave-plugins/plugins/$slug" ] || continue
    ditto "$b" "$APP/Contents/Resources/Plugins/$kind/$(basename "$b")"
  done
done

sign() { codesign --force --timestamp --options runtime --sign "$ID" "$@" 2>&1 | grep -v 'replacing existing' || true; }
find "$APP/Contents/Resources/Plugins" -maxdepth 2 \( -name '*.vst3' -o -name '*.clap' \) -print0 | while IFS= read -r -d '' b; do sign "$b"; done
# The MCP server beside the app's binary (inside-out: before the app).
if [ -f "$APP/Contents/MacOS/bloom-mcp" ]; then sign "$APP/Contents/MacOS/bloom-mcp"; fi
sign --entitlements build/bloom.entitlements "$APP"
codesign --verify --deep --strict "$APP"
echo "signed $APP ($(ls "$APP/Contents/Resources/Plugins/VST3" | wc -l | tr -d ' ') plugins inside)"

if [ "${1:-}" = "--dmg" ]; then
  DMG=build/Bloom-$VERSION-unstable.dmg DMG_OUT=1 scripts/ship/bloom-dmg.sh >/dev/null
  codesign --force --timestamp --sign "$ID" "build/Bloom-$VERSION-unstable.dmg"
  echo "build/Bloom-$VERSION-unstable.dmg"
fi
