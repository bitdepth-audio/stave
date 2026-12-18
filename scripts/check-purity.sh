#!/usr/bin/env bash
# Functional core, imperative shell (OVERHAUL.md V6): the pure
# crates — DSP (stave-dsp), layout and the Scene IR (stave-ui), the
# rasterizer (stave-raster), faces (stave-face), measurement
# (stave-measure), the protocol models (stave-model), WAV parsing and
# sample conversion (stave-wav), the SIMD kernels (stave-simd) — compute; they do
# not read clocks, files, the environment or randomness, start threads,
# keep global or hidden mutable state, or touch atomics and locks. So the
# same inputs give the same pixels and samples: golden images, replays
# and the simulated host hold. Effects live in the shell (stave-core's
# runtime, the format wrappers, stave-cocoa, stave-host, the tools).
#
# An exception is a line in ALLOWED below, with its reason.
#
#   scripts/check-purity.sh
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

PURE=(crates/stave-dsp/src crates/stave-ui/src crates/stave-raster/src
      crates/stave-face/src crates/stave-measure/src crates/stave-model/src
      crates/stave-font/src crates/stave-wav/src crates/stave-simd/src)
EFFECTS='std::time|Instant::now|SystemTime|std::thread|thread_local!|std::fs|std::env|std::process|std::net|getrandom|rand::|Mutex|RwLock|Atomic[A-Z][a-z0-9]+|static mut|OnceLock|LazyLock|OnceCell|RefCell|Cell<'

# path:pattern — why it may stay.
ALLOWED=(
  # Data-parallel bake: every pixel is a pure function of its position;
  # threads split rows, so the image is the same on any schedule.
  'crates/stave-face/src/material.rs:std::thread'
  # The one data-parallel map (design studies, the Levenberg–Marquardt
  # Jacobian, captures, fits, stepped tones): each case a pure function
  # of its input, run on the caller's thread count and gathered by index,
  # so the numbers are the same on any schedule (par::tests,
  # levenberg_marquardt::tests::threads_do_not_change_the_result).
  'crates/stave-measure/src/par.rs:std::thread|Mutex|Atomic[A-Z][a-z0-9]+'
  # The thread cap (RAYON_NUM_THREADS, else STAVE_OFFLOAD_JOBS, else the
  # machine): read here once for every test and tool; nothing computed
  # depends on it.
  'crates/stave-measure/src/par.rs:std::env|std::thread::available_parallelism'
  # Whether the run blesses (STAVE_BLESS=1, refused under CI): the one
  # switch of every test that holds a committed file, beside the sheets
  # it governs. `hold` and the rest take it as an argument.
  'crates/stave-measure/src/budget.rs:std::env'
  # Memoised bakes: a cache hit returns the image a miss would compute.
  'crates/stave-face/src/part.rs:RefCell'
  # Clip layers reused across clips (an allocation pool): a reused layer
  # is cleared where the clip reads it, so the picture is the same as
  # with a fresh one.
  'crates/stave-raster/src/lib.rs:thread_local!'
  'crates/stave-raster/src/lib.rs:RefCell'
  # Coverage-mask buffers reused across fills (an allocation pool): a
  # reused buffer is resized and zero-filled before every mask, so the
  # coverage is the same as with fresh ones (a 2x face's fills otherwise
  # allocate and free megabytes per frame).
  'crates/stave-raster/src/coverage.rs:thread_local!'
  'crates/stave-raster/src/coverage.rs:RefCell'
  # Trace's scrolling history: one sample per frame time (6e07cd1), so a
  # frame painted twice paints the same, and a replayed frame sequence
  # paints the same pictures.
  'crates/stave-face/src/parts/meter.rs:Mutex'
)

hits=$(git grep -nIE "$EFFECTS" -- "${PURE[@]}" | grep -vE '^[^:]+:[0-9]+:\s*//' || true)
fail=0
while IFS= read -r hit; do
  [[ -z "$hit" ]] && continue
  file=${hit%%:*}
  ok=0
  for a in "${ALLOWED[@]}"; do
    if [[ "$file" == "${a%%:*}" && "$hit" =~ ${a#*:} ]]; then ok=1; fi
  done
  if [[ $ok == 0 ]]; then
    echo "effect in a pure crate: $hit"
    fail=1
  fi
done <<< "$hits"
if [[ $fail != 0 ]]; then
  echo "check-purity: move the effect to the shell, or add it to ALLOWED in $0 with its reason" >&2
  exit 1
fi
echo "check-purity: ok"
