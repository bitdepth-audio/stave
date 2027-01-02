#!/usr/bin/env bash
# Every macOS download, signed with Developer ID, notarized, stapled and
# audited: the ship step of ci/ship.yaml (bitdepth-audio.work m-b1a0c102).
#
#   scripts/ship/mac-ship.sh --plugins <stave-plugins checkout> --out <dir> [--dry-run]
#
# Inside-out, so every ticket travels with the file a buyer gets:
#
#   1. build     Bloom.app (build-release.sh) and every Bitdepth plugin as
#                VST3, CLAP and AU (bitdepth-plugins.sh)
#   2. keychain  the run's signing keychain from the lent credentials
#                (keychain.sh); deleted at exit, pass or fail
#   3. plugins   signed (hardened runtime, secure timestamp), notarized
#                as one zip, each stapled
#   4. app       the stapled VST3 and CLAP plugins, and the presets, copied into
#                Contents/Resources/Plugins, bloom-mcp then the app signed
#                (scripts/ship/Bloom.entitlements), notarized, stapled
#   5. dmg       Bloom-<version>.dmg (bloom-dmg.sh) signed, notarized, stapled
#   6. pkg       Bitdepth-Plugins-<version>.pkg (plugins-pkg.sh), notarized,
#                stapled
#   7. audit     audit.sh over the DMG and the pkg, and every bundle in
#                them: <out>/audit.md and audit.json (commit a passing
#                audit.json as docs/ship/signing-audit.json; site-facts.py
#                reads it)
#
# Only when the audit passes are the DMG and the pkg copied to <out>, so
# nothing that a stranger's Mac would warn about leaves this step.
set -euo pipefail
source "$(dirname "$0")/lib.sh"
source "$ROOT/scripts/lib/sign-macos.sh"
note() { echo "==> $*"; }

PLUGINS=
DEST=
while (( $# )); do
  case "$1" in
    --plugins) PLUGINS=${2:?--plugins needs a checkout}; shift ;;
    --out) DEST=${2:?--out needs a folder}; shift ;;
    --dry-run) DRY_RUN=1 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done
[[ -n $PLUGINS && -n $DEST ]] || { echo "usage: $0 --plugins <stave-plugins checkout> --out <dir> [--dry-run]" >&2; exit 2; }

# The tools this step needs, before anything is built.
missing=()
for t in codesign spctl pkgbuild productbuild hdiutil ditto swiftc cargo; do
  command -v "$t" >/dev/null || missing+=("$t")
done
for t in notarytool stapler; do
  xcrun --find "$t" >/dev/null 2>&1 || missing+=("xcrun $t")
done
if (( ${#missing[@]} )) && (( ! DRY_RUN )); then
  echo "this machine cannot ship macOS: missing ${missing[*]} (Xcode or its command-line tools)" >&2
  exit 1
fi

WORK=$OUT/mac-ship
BUILT=$WORK/plugins
DMG=build/Bloom-$VERSION.dmg
PKG=$WORK/Bitdepth-Plugins-$VERSION.pkg
run rm -rf "$WORK"
run mkdir -p "$WORK" "$DEST"

note "1. build"
run scripts/ship/build-release.sh
run scripts/ship/bitdepth-plugins.sh "$PLUGINS" "$BUILT"

note "2. keychain"
if (( DRY_RUN )); then
  echo "+ eval \$(scripts/ship/keychain.sh create $WORK/keychain)"
  STAVE_SIGN_IDENTITY="<Developer ID Application>" STAVE_INSTALLER_IDENTITY="<Developer ID Installer>" STAVE_NOTARY_PROFILE=bitdepth-ship
else
  trap 'scripts/ship/keychain.sh delete "$WORK/keychain"' EXIT
  eval "$(scripts/ship/keychain.sh create "$WORK/keychain")"
fi
export STAVE_INSTALLER_IDENTITY

sign() { run codesign --force --timestamp --options runtime --sign "$STAVE_SIGN_IDENTITY" "$@"; }
submit() { if (( DRY_RUN )); then echo "+ notarize $1"; else notarize "$1"; fi; }

note "3. plugins"
bundles=()
for b in "$BUILT"/VST3/*.vst3 "$BUILT"/CLAP/*.clap "$BUILT"/Components/*.component; do
  [[ -e $b ]] && bundles+=("$b")
done
(( ${#bundles[@]} || DRY_RUN )) || { echo "no plugins built in $BUILT" >&2; exit 1; }
for b in "${bundles[@]}"; do sign "$b"; done
run ditto -c -k --keepParent "$BUILT" "$WORK/plugins.zip"
submit "$WORK/plugins.zip"
for b in "${bundles[@]}"; do run xcrun stapler staple "$b"; done

note "4. app"
for kind in VST3 CLAP Presets; do
  run rm -rf "$APP/Contents/Resources/Plugins/$kind"
  run mkdir -p "$APP/Contents/Resources/Plugins/$kind"
  for b in "$BUILT/$kind"/*; do
    [[ -e $b ]] && run ditto "$b" "$APP/Contents/Resources/Plugins/$kind/$(basename "$b")"
  done
done
sign "$APP/Contents/MacOS/bloom-mcp"
sign --entitlements scripts/ship/Bloom.entitlements "$APP"
run codesign --verify --deep --strict "$APP"
run ditto -c -k --keepParent "$APP" "$WORK/Bloom.zip"
submit "$WORK/Bloom.zip"
run xcrun stapler staple "$APP"

note "5. dmg"
run env DMG="$DMG" scripts/ship/bloom-dmg.sh
run codesign --force --timestamp --sign "$STAVE_SIGN_IDENTITY" "$DMG"
submit "$DMG"
run xcrun stapler staple "$DMG"

note "6. pkg"
dry=()
(( DRY_RUN )) && dry=(--dry-run)
run scripts/ship/plugins-pkg.sh "$BUILT" "$PKG" "${dry[@]}"
submit "$PKG"
run xcrun stapler staple "$PKG"

note "7. audit"
run scripts/ship/audit.sh --md "$WORK/audit.md" --json "$WORK/audit.json" "$DMG" "$PKG"
run cp "$WORK/audit.md" "$WORK/audit.json" "$DMG" "$PKG" "$DEST/"
echo "$DEST"
