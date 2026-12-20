#!/usr/bin/env bash
# Make Bloom's launch clip: a 20 s 1080×1920 cut (Reels, TikTok) and a
# 1920×1080 cut (YouTube, KVR), H.264 + AAC at 60 fps, and a poster PNG of
# each. Linux, no GPU or audio device needed.
#
#   scripts/promo/launch-clip.sh OUT_DIR
#
# Needs: FFMPEG (an ffmpeg with libx264), PLUGINS (a folder holding the
# release .so files of stave-plugins' Timber, Alnico, Chime and Vault,
# e.g. `cargo build --release -p stave-timber-vst3 -p stave-alnico-vst3
# -p stave-chime-vst3 -p stave-vault-vst3` there), and a release
# `bitdepth` (built here if missing).
#
# 1. A headless Bloom with those plugins makes the session
#    (launch_session.py) and exports Main and stems offline.
# 2. promo_test.rs draws Bloom's window over the export, frame by frame,
#    and pipes the frames and Main to ffmpeg.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OUT="$(mkdir -p "${1:?usage: launch-clip.sh OUT_DIR}" && cd "$1" && pwd)"
: "${FFMPEG:?FFMPEG names an ffmpeg with libx264}"
: "${PLUGINS:?PLUGINS names the folder with the plugins .so files}"
cargo() { bash "$ROOT/ci/tools.sh" run cargo "$@"; }
TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"
BLOOM="$TARGET/release/bitdepth"
[[ -x "$BLOOM" ]] || cargo build --release -p bitdepth-daw --bin bitdepth

work="$(mktemp -d)"
trap 'kill "${bloom:-}" 2>/dev/null || true; rm -rf "$work"' EXIT
mkdir -p "$work/home/.clap" "$work/config" "$work/export"
for p in timber alnico chime vault; do
  cp "$PLUGINS/libstave_${p}_vst3.so" "$work/home/.clap/${p^}.clap"
done

HOME="$work/home" XDG_CONFIG_HOME="$work/config" "$BLOOM" open --headless --no-audio \
  --port 0 --project "$work/Launch" >"$work/bloom.log" 2>&1 &
bloom=$!
port=
for _ in $(seq 600); do
  port="$(sed -n 's|.*Bloom engine API at http://127.0.0.1:\([0-9]*\).*|\1|p' "$work/bloom.log" | head -n 1)"
  [[ -n "$port" ]] && break
  kill -0 "$bloom" || { cat "$work/bloom.log"; exit 1; }
  sleep 0.2
done
[[ -n "$port" ]] || { echo "Bloom did not start:"; cat "$work/bloom.log"; exit 1; }
python3 "$ROOT/scripts/promo/launch_session.py" "$port" "$work/export"
kill "$bloom"
wait "$bloom" 2>/dev/null || true

# Main is `Launch.wav`; each stem beside it is `Launch - TRACK.wav`.
main="$work/export/Launch.wav"
stems="$work/export"
cp "$main" "$OUT/bloom-launch-audio.wav"
PROMO_PROJECT="$work/Launch" PROMO_STEMS="$stems" PROMO_MAIN="$main" \
  PROMO_FFMPEG="$FFMPEG" PROMO_OUT="$OUT" \
  cargo test --release -p bitdepth-daw --lib promo_test -- --ignored --nocapture
ls -l "$OUT"
