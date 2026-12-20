#!/usr/bin/env bash
# Build every Bitdepth plugin in a stave-plugins checkout (each crate
# under plugins/) for this machine and lay them out as the Windows and
# Linux downloads carry them:
#
#   <out>/VST3/Bitdepth<Name>.vst3   the VST3 bundle (Contents/<arch>-win/…
#                                    or Contents/<arch>-linux/…)
#   <out>/CLAP/Bitdepth<Name>.clap   the library itself
#
# Bloom installs them into the user's plugin folders at launch
# (tools/bitdepth-daw/src/bundled_plugins.rs). The Mac app carries its
# own (scripts/ship/bloom-signed-app.sh). Under STAVE_WIN_SIGN_CERT each
# Windows library is Authenticode-signed, as windows-zip.sh signs Bloom.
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
[[ $STAVE_OS != macos ]] || { echo "the Mac app carries its plugins (scripts/ship/bloom-signed-app.sh)" >&2; exit 2; }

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

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PLUGINS/target}" STAVE_BUNDLE_BRAND=bitdepth STAVE_BUNDLE_VENDOR=audio.bitdepth
run rm -rf "$DEST"
for ext in vst3 clap; do
  kind=$(tr '[:lower:]' '[:upper:]' <<<"$ext")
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
(( DRY_RUN )) || echo "$(ls "$DEST/VST3" | wc -l | tr -d ' ') VST3 and $(ls "$DEST/CLAP" | wc -l | tr -d ' ') CLAP plugins in $DEST"
