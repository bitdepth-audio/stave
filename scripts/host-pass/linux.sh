#!/usr/bin/env bash
# The host pass's Linux leg (ci/host-pass.yaml): build every plugin of a
# stave-plugins checkout in release at its pinned framework (what ships),
# stage each as SLUG.clap and SLUG.vst3, build the stave CLI and Bloom
# from this checkout, and play every bundle in each host of
# HOST_PASS_HOSTS (default: REAPER, then Bloom) under Xvfb
# (scripts/host-pass.py), writing compat/.
#
#   ci/tools.sh run scripts/host-pass/linux.sh PLUGINS_CHECKOUT [host-pass.py option…]
#
# Run under `ci/tools.sh run` with `rust alsa reaper bloom-window`
# installed: it needs the pinned cargo, REAPER, ALSA (to build Bloom) and
# what Bloom's window needs under Xvfb. The cells name
# the run that recorded them, ctrl:run/$CTRL_RUN. HOST_PASS_WORK (default
# /tmp/host-pass) holds the bundles and every cell's work directory.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
PLUGINS="$(cd "${1:?usage: linux.sh PLUGINS_CHECKOUT [host-pass.py option…]}" && pwd)"
shift
: "${CTRL_RUN:?CTRL_RUN names the ctrl run recording the cells}"
WORK="${HOST_PASS_WORK:-/tmp/host-pass}"
TARGET="${CARGO_TARGET_DIR:-$PLUGINS/target}"
read -ra hosts <<<"${HOST_PASS_HOSTS:-reaper bloom}"

cd "$PLUGINS"
[[ -x scripts/prepare.sh ]] && scripts/prepare.sh
crates=()
for toml in plugins/*/Cargo.toml; do
  crates+=("$(grep -m1 '^name' "$toml" | cut -d'"' -f2)")
done
cargo build --release --locked $(printf -- '-p %s ' "${crates[@]}")

bundles="$WORK/bundles"
rm -rf "$bundles"
mkdir -p "$bundles"
for toml in plugins/*/Cargo.toml; do
  slug=$(basename "$(dirname "$toml")")
  crate=$(grep -m1 '^name' "$toml" | cut -d'"' -f2)
  lib="$TARGET/release/lib${crate//-/_}.so"
  # A CLAP on Linux is the library itself; a VST3 is a bundle directory
  # whose library is named after it.
  cp "$lib" "$bundles/$slug.clap"
  mkdir -p "$bundles/$slug.vst3/Contents/x86_64-linux"
  cp "$lib" "$bundles/$slug.vst3/Contents/x86_64-linux/$slug.so"
done
echo "staged ${#crates[@]} plugins in $bundles"

cd "$ROOT"
cargo build --release --locked -p stave-cli
if [[ " ${hosts[*]} " == *" bloom "* ]]; then
  cargo build --release --locked -p bitdepth-daw --bin bitdepth
fi
release="${CARGO_TARGET_DIR:-$ROOT/target}/release"
# Every host plays every cell; the leg fails if any host's pass did.
status=0
for host in "${hosts[@]}"; do
  python3 scripts/host-pass.py "$host" --bloom "$release/bitdepth" \
    --stave "$release/stave" \
    --bundles "$bundles" --format clap --format vst3 \
    --plugins-version "$(git -C "$PLUGINS" rev-parse HEAD)" \
    --run "ctrl:run/$CTRL_RUN" --work "$WORK/cells" "$@" || status=1
done
exit $status
