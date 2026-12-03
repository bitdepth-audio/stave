#!/usr/bin/env bash
# Package build/Bloom.app (from build-release.sh) as the installer
# disk image build/Bloom-<version>.dmg: the app, an Applications link
# and a dark window background, laid out without scripting Finder.
#
#   scripts/ship/dmg.sh [--dry-run]
set -euo pipefail
source "$(dirname "$0")/lib.sh"

while (( $# )); do
  case "$1" in
    --dry-run) DRY_RUN=1 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done
DMG=build/Bloom-$VERSION.dmg
ROOTDIR=$OUT/dmg-root
RW=$OUT/Bloom-rw.dmg
# The window, points (the background is drawn to fit; dsstore.swift places the icons).
W=600
H=400

if (( ! DRY_RUN )) && [[ ! -d $APP ]]; then
  echo "no $APP: run scripts/ship/build-release.sh first" >&2
  exit 1
fi

# The image's contents.
run rm -rf "$ROOTDIR"
run mkdir -p "$ROOTDIR/.background"
run ditto "$APP" "$ROOTDIR/Bloom.app"
run ln -s /Applications "$ROOTDIR/Applications"
art_tool
run "$OUT/art" background "$OUT/background.png" $W $H 1
run "$OUT/art" background "$OUT/background@2x.png" $W $H 2
run tiffutil -cathidpicheck "$OUT/background.png" "$OUT/background@2x.png" -out "$ROOTDIR/.background/background.tiff"

# A writable HFS+ image, mounted out of Finder's sight to write the
# window layout against its real volume, then compressed.
run swiftc -O -o "$OUT/dsstore" scripts/ship/dsstore.swift
run hdiutil create -quiet -ov -fs HFS+ -volname Bloom -format UDRW -srcfolder "$ROOTDIR" "$RW"
MOUNT=/Volumes/Bloom
if (( DRY_RUN )); then
  run hdiutil attach -nobrowse -noautoopen -readwrite "$RW"
else
  MOUNT=$(hdiutil attach -nobrowse -noautoopen -readwrite "$RW" | awk -F'\t' '/\/Volumes\// {print $NF}' | tail -1)
  echo "+ hdiutil attach → $MOUNT"
  trap 'hdiutil detach -quiet "$MOUNT" 2>/dev/null || hdiutil detach -quiet -force "$MOUNT" 2>/dev/null || true' EXIT
fi
run "$OUT/dsstore" "$MOUNT" .background/background.tiff Bloom.app $W $H
run rm -rf "$MOUNT/.fseventsd"
run hdiutil detach -quiet "$MOUNT"
trap - EXIT
run hdiutil convert -quiet "$RW" -ov -format UDZO -imagekey zlib-level=9 -o "$DMG"
run rm -f "$RW"
run hdiutil verify -quiet "$DMG"

# Signing and notarizing the DMG go here once a Developer ID exists:
# docs/shipping.md ("Sign and notarize").
echo "$DMG"
