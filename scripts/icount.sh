#!/usr/bin/env bash
# Deterministic performance regression (DSP.md P2): instructions per
# sample of each stage in crates/stave-dsp/benches/stages.rs, held to a
# committed baseline. Wall clock on a shared runner is noise; an
# instruction count is the same on every run. Two platforms, each with
# its own counter and baseline beside the bench:
#
#   Linux x86_64          valgrind's cachegrind   stages.icount
#   macOS, Apple Silicon  the CPU's own counter   stages.icount.macos-arm64
#
#   scripts/icount.sh              # check: fail when a stage costs > the threshold more
#   scripts/icount.sh check biquad triode    # only these stages
#   scripts/icount.sh bless        # rewrite this platform's baseline from this machine
#   scripts/icount.sh bless triode # move only these stages' lines
#   ICOUNT_THRESHOLD=2 scripts/icount.sh     # another threshold (percent)
#   ICOUNT_SUITE=blocks scripts/icount.sh    # the engine's graphs, per block
#   ICOUNT_BIN=path/to/stages scripts/icount.sh measure   # a bench built earlier (an A/B's other side)
#
# Linux: each stage runs twice under cachegrind, for 16384 and 32768
# samples; the difference over 16384 is its per-sample count, so
# construction, prepare and process start-up cancel exactly. The counts
# depend on the compiler, valgrind, glibc (libm) and the CPU family, so
# the baseline is blessed where CI runs: x86_64 Ubuntu 24.04 (glibc 2.39,
# valgrind 3.22) — GitHub's ubuntu-24.04 runner, or a Linux build host
# that matches it:
#
#   STAVE_OFFLOAD_FETCH=crates/stave-dsp/benches/stages.icount \
#     scripts/offload.sh linux -- scripts/icount.sh bless
#
# macOS on Apple Silicon (the first platform: the NEON code that ships):
# the instructions the process retired, as the kernel accounts them from
# the CPU's counter (`/usr/bin/time -l`; no root, no tool to install).
# That count includes what the kernel ran on the process's behalf, which
# only ever adds, so each length runs ICOUNT_ROUNDS times (5) and the
# least is kept; and a stage runs for as many periods of the bench's
# noise as retire about 10^9 instructions, so what is left of that is
# small beside the stage. Measured on an M1 under other builds (load 40
# to 130): the same binary counted again differs by at most 0.5% a
# stage; the threshold there is 2%. The cycles a sample are recorded
# beside the counts and never gated: they move with the core the
# scheduler chose and the machine's load (the same binary, 5 to 15%).
# The counts depend on the compiler and macOS's libm: bless on the
# reference Mac (scripts/datasheet.sh's STAVE_REFERENCE_HOST). A bless
# there also appends what it measured to stages.icount.macos-arm64.history
# (date, commit, load, stage, instructions, cycles): the record of every
# time the baseline moved and what the stage cost in cycles then.
#
# Bless on purpose: when a change makes a stage dearer and that is the
# price of the change, or cheaper (the check reports a drop beyond the
# threshold, so the gain is locked in). Every run writes its counts to
# target/icount/, which CI uploads: that file is a baseline ready to
# commit.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
MODE="${1:-check}"
[[ $# -gt 0 ]] && shift
case "$MODE" in check | bless | measure) ;; *)
  echo "usage: $0 [check|bless|measure] [STAGE...]" >&2; exit 2 ;;
esac
# A suite is a bench target that lists its entries (`list`) and runs one
# for a count (`count ID N`), with its baselines beside it: the DSP stages
# per sample, or the engine's graphs per block (ICOUNT_SUITE=blocks:
# crates/bitdepth-engine/benches/blocks.rs, engine overhead on graphs
# whose processors do next to nothing). SHORT and LONG are the two
# lengths cachegrind runs; PERIOD is the length the Mac's runs are whole
# multiples of (the stages bench's noise repeats every 65536 samples).
SUITE="${ICOUNT_SUITE:-stages}"
case "$SUITE" in
  stages) PKG=stave-dsp UNIT=sample SHORT=16384 LONG=32768 PERIOD=65536 ;;
  blocks) PKG=bitdepth-engine UNIT=block SHORT=256 LONG=512 PERIOD=256 ;;
  *) echo "icount: no suite $SUITE (stages, blocks)" >&2; exit 2 ;;
esac
ROUNDS="${ICOUNT_ROUNDS:-5}"
OUT="${ICOUNT_OUT:-target/icount}"
case "$(uname -s)-$(uname -m)" in
  Linux-*)
    COUNTER=cachegrind
    BASELINE=crates/$PKG/benches/$SUITE.icount
    THRESHOLD="${ICOUNT_THRESHOLD:-5}"
    command -v valgrind >/dev/null || { echo "icount: needs valgrind on Linux" >&2; exit 2; }
    ;;
  Darwin-arm64)
    COUNTER=rusage
    BASELINE=crates/$PKG/benches/$SUITE.icount.macos-arm64
    THRESHOLD="${ICOUNT_THRESHOLD:-2}"
    ;;
  *)
    echo "icount: counts on Linux (valgrind) and on macOS on Apple Silicon; this is $(uname -sm)" >&2
    exit 2
    ;;
esac
HISTORY="$BASELINE.history"
MEASURED="$OUT/$(basename "$BASELINE")"

# The shipping profile (bench inherits release: fat LTO, one codegen unit).
# Its path is cargo's "Executable … (PATH)" line.
BIN="${ICOUNT_BIN:-$(cargo bench --locked --color never -p "$PKG" --bench "$SUITE" --no-run 2>&1 \
  | tee /dev/stderr | sed -n 's/^ *Executable .*(\(.*\))$/\1/p' | tail -1)}"
[[ -x "$BIN" ]] || { echo "icount: could not build the $SUITE bench" >&2; exit 1; }
# The level the stages' level bodies run at under this counter (an x86
# processor with AVX2 runs them at x86-64-v3; valgrind has emulated AVX2
# and FMA on amd64 since 3.9 and passes them through CPUID, so on such a
# runner the counts are that path's; this line says which ran).
if [[ "$SUITE" == stages ]]; then
  if [[ "$COUNTER" == cachegrind ]]; then
    echo "icount: stages level under valgrind: $(valgrind --tool=none -q "$BIN" level)" >&2
  else
    echo "icount: stages level: $("$BIN" level)" >&2
  fi
fi

refs() { # the instructions executed by `stages count ID N` under cachegrind
  valgrind --tool=cachegrind --cache-sim=no --cachegrind-out-file=/dev/null \
    "$BIN" count "$1" "$2" 2>&1 >/dev/null | awk '/I *refs:/ { gsub(",", "", $NF); print $NF }'
}

retired() { # "INSTRUCTIONS CYCLES" of `stages count ID N`, each the least of ROUNDS runs
  local id="$1" n="$2" r
  for ((r = 0; r < ${3:-$ROUNDS}; r++)); do
    /usr/bin/time -l "$BIN" count "$id" "$n" 2>&1 >/dev/null \
      | awk '/instructions retired/ { i = $1 } /cycles elapsed/ { c = $1 } END { print i, c }'
  done | awk 'NF == 2 { if (!n++ || $1 < i) i = $1; if (n == 1 || $2 < c) c = $2 } END { if (n) print i, c }'
}

# One line a stage: ID, instructions a sample, and on the Mac cycles a sample.
per_sample() {
  local id="$1" a b
  if [[ "$COUNTER" == cachegrind ]]; then
    a="$(refs "$id" "$SHORT")"
    b="$(refs "$id" "$LONG")"
    [[ -n "$a" && -n "$b" ]] || { echo "icount: $id did not run under valgrind" >&2; exit 1; }
    awk -v id="$id" -v a="$a" -v b="$b" -v n=$((LONG - SHORT)) 'BEGIN { printf "%s\t%.2f\n", id, (b - a) / n }'
    return
  fi
  # A first look sizes the run: whole periods of the noise, doubled until
  # they retire about 10^9 instructions (at most 1024 periods).
  local estimate periods=1
  a="$(retired "$id" "$PERIOD" 1)"
  b="$(retired "$id" $((2 * PERIOD)) 1)"
  [[ -n "$a" && -n "$b" ]] || { echo "icount: $id did not run, or this macOS reports no instruction count" >&2; exit 1; }
  estimate=$(((${b% *} - ${a% *}) / PERIOD))
  ((estimate > 0)) || estimate=1
  while ((periods * PERIOD * estimate < 1000000000 && periods < 1024)); do periods=$((periods * 2)); done
  a="$(retired "$id" "$PERIOD")"
  b="$(retired "$id" $(((periods + 1) * PERIOD)))"
  awk -v id="$id" -v a="$a" -v b="$b" -v n=$((periods * PERIOD)) 'BEGIN {
    split(a, s, " "); split(b, l, " ")
    printf "%s\t%.2f\t%.2f\n", id, (l[1] - s[1]) / n, (l[2] - s[2]) / n
  }'
}

mkdir -p "$OUT"
if [[ "$COUNTER" == cachegrind ]]; then
  ENVLINE="# $(valgrind --version) · glibc $(getconf GNU_LIBC_VERSION | cut -d" " -f2) · $(rustc --version | cut -d' ' -f1-2) · $(uname -m)"
  {
    echo "# Instructions per $UNIT of each entry in crates/$PKG/benches/$SUITE.rs,"
    echo "# counted by scripts/icount.sh (cachegrind; $LONG minus $SHORT ${UNIT}s)."
    echo "# Bless on x86_64 Ubuntu 24.04 (CI's runner, or a matching Linux host):"
    echo "#   ${ICOUNT_SUITE:+ICOUNT_SUITE=$SUITE }scripts/icount.sh bless"
    echo "$ENVLINE"
  } > "$MEASURED"
else
  ENVLINE="# macOS $(sw_vers -productVersion) · $(sysctl -n machdep.cpu.brand_string) · $(rustc --version | cut -d' ' -f1-2) · $(uname -m)"
  {
    echo "# Instructions per $UNIT of each entry in crates/$PKG/benches/$SUITE.rs,"
    echo "# counted by scripts/icount.sh on macOS on Apple Silicon (the instructions the"
    echo "# process retired, least of $ROUNDS runs), and the cycles per $UNIT beside them"
    echo "# (recorded, never gated). Bless on the reference Mac:"
    echo "#   ${ICOUNT_SUITE:+ICOUNT_SUITE=$SUITE }scripts/icount.sh bless"
    echo "$ENVLINE"
  } > "$MEASURED"
fi

STAGES=("$@")
if ((${#STAGES[@]} == 0)); then
  while IFS=$'\t' read -r id _; do STAGES+=("$id"); done < <("$BIN" list)
fi
for id in "${STAGES[@]}"; do
  per_sample "$id" >> "$MEASURED"
done

if [[ "$MODE" == bless ]]; then
  if (($# == 0)) || [[ ! -f "$BASELINE" ]]; then
    cp "$MEASURED" "$BASELINE"
  else
    # Only the stages named move; the rest of the baseline stays.
    awk -F'\t' '
      FNR == NR { if (!/^#/) new[$1] = $0; next }
      /^#/ { next }
      { if ($1 in new) { print new[$1]; delete new[$1] } else print }
      END { for (id in new) print new[id] }
    ' "$MEASURED" "$BASELINE" > "$OUT/merged"
    { grep '^#' "$MEASURED"; cat "$OUT/merged"; } > "$BASELINE"
  fi
  if [[ "$COUNTER" == rusage ]]; then
    # The Mac's record of each bless: when, at which commit, under what
    # 1-minute load, and each stage's instructions and cycles a sample.
    [[ -f "$HISTORY" ]] || printf '# date\tcommit\tload\tstage\tinstructions\tcycles\n' > "$HISTORY"
    commit="$(git rev-parse --short HEAD 2>/dev/null || echo "${ICOUNT_COMMIT:-unknown}")"
    awk -F'\t' -v OFS='\t' -v d="$(date -u +%FT%TZ)" -v c="${ICOUNT_COMMIT:-$commit}" \
      -v l="$(sysctl -n vm.loadavg | awk '{ print $2 }')" \
      '!/^#/ { print d, c, l, $1, $2, $3 }' "$MEASURED" >> "$HISTORY"
  fi
  echo "icount: blessed $BASELINE"
  grep -v '^#' "$BASELINE"
  exit 0
fi
if [[ "$MODE" == measure ]]; then
  grep -v '^#' "$MEASURED"
  exit 0
fi
[[ -f "$BASELINE" ]] || { echo "icount: no $BASELINE yet: ${ICOUNT_SUITE:+ICOUNT_SUITE=$SUITE }scripts/icount.sh bless"; exit 1; }
# check: every stage measured against the baseline; with no stages
# named, the two must also hold the same stages.
base_env="$(grep -E '^# (valgrind|macOS)' "$BASELINE" || true)"
[[ "$base_env" == "$ENVLINE" ]] || echo "icount: note — measured with '${ENVLINE#\# }', baseline from '${base_env#\# }'"
all=$(($# == 0))
awk -F'\t' -v threshold="$THRESHOLD" -v all="$all" '
  /^#/ { next }
  FNR == NR { base[$1] = $2; cycles[$1] = $3; next }
  {
    seen[$1] = 1
    if (!($1 in base)) { printf "  %-22s %10s %10.2f   NEW — not in the baseline\n", $1, "-", $2; bad = 1; next }
    d = ($2 - base[$1]) / base[$1] * 100
    flag = ""
    if (d > threshold) { flag = "   REGRESSED"; bad = 1 }
    else if (d < -threshold) { flag = "   improved (bless to lock it in)" }
    # Cycles (macOS), for the reader: never part of the verdict.
    time = ""
    if (cycles[$1] > 0 && $3 > 0) time = sprintf("   cycles %.2f -> %.2f (%+.1f%%)", cycles[$1], $3, ($3 - cycles[$1]) / cycles[$1] * 100)
    printf "  %-22s %10.2f %10.2f %+7.2f%%%s%s\n", $1, base[$1], $2, d, time, flag
  }
  END {
    if (all) for (s in base) if (!(s in seen)) { printf "  %-22s %10.2f %10s   GONE — still in the baseline\n", s, base[s], "-"; bad = 1 }
    exit bad
  }
' "$BASELINE" "$MEASURED" > "$OUT/report.txt" && status=0 || status=$?
printf "  %-22s %10s %10s %8s\n" stage baseline now change
cat "$OUT/report.txt"
if ((status)); then
  echo "icount: a stage regressed more than +$THRESHOLD% instructions/$UNIT, or the stages and the baseline differ."
  echo "If the change is intended: ${ICOUNT_SUITE:+ICOUNT_SUITE=$SUITE }scripts/icount.sh bless (where this baseline is blessed: see its header) and commit $BASELINE."
  exit 1
fi
echo "icount: every stage within +$THRESHOLD% of the baseline"
