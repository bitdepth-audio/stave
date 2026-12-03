#!/usr/bin/env bash
# Package the (already signed) build/Bloom.app as build/Bloom-<version>.dmg:
# the app, an Applications link and Read Me First.
set -euo pipefail
cd "$(dirname "$0")/../.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' tools/bitdepth-daw/Cargo.toml | head -1)
STAGE=build/dmg-stage; DMG=${DMG:-build/Bloom-$VERSION.dmg}
rm -rf "$STAGE" "$DMG"; mkdir -p "$STAGE"
ditto build/Bloom.app "$STAGE/Bloom.app"
ln -s /Applications "$STAGE/Applications"
cat > "$STAGE/Read Me First.txt" <<'TXT'
Bloom by Bitdepth — Early Access

1. Drag Bloom to Applications, then open it.
2. Allow the microphone when macOS asks: Bloom records from your audio interface.
3. On first launch Bloom installs the Bitdepth plugins (VST3 and CLAP) for your
   other DAWs too. Restart those DAWs to see them.

On first launch Bloom sends a quiet test tone out of your interface's line
outputs to find what is connected; turn monitors down if anything loud is
patched in. Requires macOS 11 or later on Apple Silicon.
TXT
hdiutil create -quiet -volname "Bloom" -srcfolder "$STAGE" -fs HFS+ -format UDZO -imagekey zlib-level=9 "$DMG"
echo "$DMG"
