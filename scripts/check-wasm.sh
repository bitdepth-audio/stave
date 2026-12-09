#!/usr/bin/env bash
# Bloom's browser build as a gate: the DAW library and the crates under it
# compile for wasm32-unknown-unknown (the web backend in
# crates/bitdepth-plugins/src/web.rs and the DAW's `cfg(target_arch =
# "wasm32")` arms, which no other build reaches).
#
# It checks; it does not deny warnings: the native-only code those arms
# leave uncalled warns as dead on this target. tools/bloom-web (the page's
# crate, outside the workspace) is not checked: it needs a stave-plugins
# checkout beside this repository.
set -euo pipefail
cd "$(dirname "$0")/.."
target=wasm32-unknown-unknown
rustup target list --installed | grep -qx "$target" || rustup target add "$target"
cargo check --locked --target "$target" -p bitdepth-daw --lib "$@"
