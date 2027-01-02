#!/usr/bin/env bash
# Build every Bitdepth plugin in a stave-plugins checkout (each crate
# under plugins/) for this machine and lay them out as the downloads
# carry them:
#
#   <out>/VST3/Bitdepth<Name>.vst3   the VST3 bundle (Contents/<arch>-win/…,
#                                    Contents/<arch>-linux/… or a macOS bundle)
#   <out>/CLAP/Bitdepth<Name>.clap   the library itself (a bundle on macOS)
#   <out>/Components/Bitdepth<Name>.component
#                                    the Audio Unit (macOS only)
#   <out>/Presets/Bitdepth<Name>/<Vendor>/<Plugin>/<Preset>.vstpreset
#                                    its factory presets, as the VST3
#                                    preset folders lay them out
#
# The presets are what `stave presets export` reads from the built VST3
# itself (each program selected, its own getState), not a second encoder.
# Bloom installs the VST3 and CLAP ones, and the presets, into the user's
# folders at launch (tools/bitdepth-daw/src/bundled_plugins.rs); on macOS
# scripts/ship/mac-ship.sh signs all three formats, puts the first two
# inside Bloom.app and packs all three into the plugins installer
# (plugins-pkg.sh). macOS bundles come out ad-hoc signed. Under
# STAVE_WIN_SIGN_CERT each Windows library is Authenticode-signed, as
# windows-zip.sh signs Bloom.
#
#   scripts/ship/bitdepth-plugins.sh <stave-plugins checkout> <out> [--dry-run]
set -euo pipefail
(( $# >= 2 )) || { echo "usage: $0 <stave-plugins checkout> <out> [--dry-run]" >&2; exit 2; }
PLUGINS=$(cd "$1" && pwd)
DEST=$2
source "$(dirname "$0")/lib.sh"
source "$ROOT/scripts/lib/bundle-common.sh"
shift 2
while (( $# )); do
  case "$1" in
    --dry-run) DRY_RUN=1 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

crates=()
for toml in "$PLUGINS"/plugins/*/Cargo.toml; do
  crates+=("$(sed -n 's/^name = "\(.*\)"/\1/p' "$toml" | head -1)")
done
(( ${#crates[@]} )) || { echo "no plugins under $PLUGINS/plugins" >&2; exit 1; }

args=()
for c in "${crates[@]}"; do args+=(-p "$c"); done
# The plugins are built against the framework in this checkout, the one
# Bloom is built from, not the release tag their manifest names (as the
# Mac app's are, through scripts/link-framework.sh in stave-plugins).
# So not --locked either: the lock moves to these path crates.
framework=$ROOT
[[ $STAVE_OS == windows ]] && framework=$(cygpath -m "$ROOT")
patch=()
for crate in stave stave-dsp stave-host stave-measure stave-test; do
  patch+=(--config "patch.'https://github.com/bitdepth-audio/stave'.$crate.path='$framework/crates/$crate'")
done
run cargo build --release --manifest-path "$PLUGINS/Cargo.toml" "${patch[@]}" "${args[@]}"
run cargo build --release --locked -p stave-cli
stave_cli="${CARGO_TARGET_DIR:-$ROOT/target}/release/stave"
[[ $STAVE_OS == windows ]] && stave_cli+=.exe

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PLUGINS/target}" STAVE_BUNDLE_BRAND=bitdepth STAVE_BUNDLE_VENDOR=audio.bitdepth
run rm -rf "$DEST"
exts=(vst3 clap)
[[ $STAVE_OS == macos ]] && exts+=(component)
for ext in "${exts[@]}"; do
  kind=$(tr '[:lower:]' '[:upper:]' <<<"$ext")
  [[ $ext == component ]] && kind=Components
  for c in "${crates[@]}"; do
    if (( DRY_RUN )); then
      echo "+ make_bundle $c release $DEST/$kind $ext"
      continue
    fi
    bundle=$(make_bundle "$c" release "$DEST/$kind" "$ext")
    if [[ -n "${STAVE_WIN_SIGN_CERT:-}" ]]; then
      if [[ -d $bundle ]]; then windows_sign "$bundle"/Contents/*-win/*.vst3; else windows_sign "$bundle"; fi
    fi
  done
done
for c in "${crates[@]}"; do
  name=$(bundle_name "$c")
  run "$stave_cli" presets export "$DEST/VST3/$name.vst3" "$DEST/Presets/$name"
done
(( DRY_RUN )) || echo "$(ls "$DEST/VST3" | wc -l | tr -d ' ') VST3, $(ls "$DEST/CLAP" | wc -l | tr -d ' ') CLAP and $(ls "$DEST/Components" 2>/dev/null | wc -l | tr -d ' ') AU plugins in $DEST"
