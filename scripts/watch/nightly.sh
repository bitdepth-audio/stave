#!/usr/bin/env bash
# The perf watcher's night on the reference Mac (scripts/watch/README.md):
# main's newest commit built and measured against the recorded history; on
# any regression beyond its spread, one GitHub issue per regressed
# dimension (or, without gh, a report file and a notification).
#
#   scripts/watch/nightly.sh          # what launchd runs, several times a night
#   WATCH_FORCE=1 scripts/watch/nightly.sh   # run now, even if tonight's is done
#
# Each slot of the night: skip when tonight's run is done; exit (to be tried
# at the next slot) while the 1-minute load is 3 or more, while anything uses
# audio or a DAW is open; wait while another bench holds the lock.
# Everything lives under WATCH_HOME (~/reduce/watch): the checkout of
# origin/main and its target directory, the history, the logs and the
# reports. Nothing else on the machine is touched: the bench has no audio
# device, no window, and the checks below only read.
set -uo pipefail
WATCH_HOME="${WATCH_HOME:-$HOME/reduce/watch}"
REPO="${WATCH_REPO:-https://github.com/bitdepth-audio/stave.git}"
BRANCH="${WATCH_BRANCH:-main}"
LOCK="${WATCH_LOCK:-$HOME/reduce/bench.lock}"
MAX_LOAD="${WATCH_MAX_LOAD:-3}"
OWNER_BLOOM="${WATCH_OWNER_BLOOM:-$HOME/bin/bloom/bitdepth}"
DAWS="Ableton Live|Logic Pro|REAPER|Bitwig Studio|Pro Tools|Studio One|Cubase|GarageBand"
HERE="$(cd "$(dirname "$0")" && pwd)"
SRC="$WATCH_HOME/stave"
HIST="$WATCH_HOME/history"
night="$(date -v-12H +%F)" # a night is named by the evening it starts on
mkdir -p "$HIST" "$WATCH_HOME/reports" "$WATCH_HOME/logs"

if [[ -f "$HIST/done-$night" && -z "${WATCH_FORCE:-}" ]]; then
  exit 0
fi
load="$(sysctl -n vm.loadavg | awk '{print $2}')"
if ! awk -v l="$load" -v m="$MAX_LOAD" 'BEGIN { exit !(l < m) }'; then
  echo "$(date '+%F %T') load $load: not quiet, trying at the next slot"
  exit 0
fi
# The owner's music comes first: a night when anything is playing or recording
# (CoreAudio holds a power assertion for every running audio device), or a DAW
# is open (the owner's Bloom unless started with --no-audio, Live, Logic, ...),
# is tried again at the next slot. Read-only checks: nothing here opens a device.
audio_in_use() {
  audio="$(pmset -g assertions | grep -m1 com.apple.audio)" ||
    audio="$(pgrep -fl "$OWNER_BLOOM" | grep -v -- --no-audio)" ||
    audio="$(pgrep -fl "$DAWS")"
}
if audio_in_use; then
  echo "$(date '+%F %T') audio in use ($audio): trying at the next slot"
  exit 0
fi

log="$WATCH_HOME/logs/$(date +%Y%m%d_%H%M%S).log"
exec > >(tee "$log") 2>&1
echo "perf watch $(date '+%F %T'), load $load"

# The checkout: its own, reset to origin's branch every night.
if [[ ! -d "$SRC/.git" ]]; then
  git clone --quiet "$REPO" "$SRC" || exit 1
fi
git -C "$SRC" remote set-url origin "$REPO"
git -C "$SRC" fetch --quiet origin "$BRANCH" || exit 1
git -C "$SRC" checkout --quiet --detach FETCH_HEAD || exit 1
git -C "$SRC" clean -qfdx -e target
rev="$(git -C "$SRC" rev-parse --short HEAD)"
echo "origin/$BRANCH at $rev"

export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
cd "$SRC" || exit 1
# Until the branch that brought this watcher is on main, main has no headroom
# search to run: the night is logged as skipped, and nothing is filed.
if ! grep -q -- "--headroom" scripts/bitdepth-bench-history.py; then
  echo "origin/$BRANCH at $rev predates the watcher's measurements: skipped"
  touch "$HIST/done-$night"
  exit 0
fi
cargo build --release --locked -q -p bitdepth-engine --bin bitdepth-bench || exit 1

# The timed part holds the bench lock that every bench on this machine takes.
until mkdir "$LOCK" 2>/dev/null; do sleep 30; done
trap 'rmdir "$LOCK" 2>/dev/null' EXIT
if audio_in_use; then
  echo "$(date '+%F %T') audio in use ($audio) after the wait: trying at the next slot"
  exit 0
fi
python3 scripts/bitdepth-bench-history.py --check --headroom --rev "$rev" \
  --bench target/release/bitdepth-bench \
  --history "$HIST/history.jsonl" --headroom-history "$HIST/headroom.jsonl" \
  --report "$WATCH_HOME/reports/engine-$night.json"
engine=$?
rmdir "$LOCK" 2>/dev/null
trap - EXIT

# Instructions on this machine's own counter, against the committed baselines.
scripts/icount.sh check > "$WATCH_HOME/reports/icount-stages-$night.txt" 2>&1
stages=$?
ICOUNT_SUITE=blocks scripts/icount.sh check > "$WATCH_HOME/reports/icount-blocks-$night.txt" 2>&1
blocks=$?
cat "$WATCH_HOME/reports/icount-stages-$night.txt" "$WATCH_HOME/reports/icount-blocks-$night.txt"

printf '{"night":"%s","date":"%s","rev":"%s","load":%s,"engine":%d,"icount_stages":%d,"icount_blocks":%d,"log":"%s"}\n' \
  "$night" "$(date -u +%FT%TZ)" "$rev" "$load" "$engine" "$stages" "$blocks" "$log" >> "$HIST/nightly.jsonl"
touch "$HIST/done-$night"

python3 "$HERE/issues.py" --rev "$rev" --night "$night" --reports "$WATCH_HOME/reports" \
  --engine "$engine" --icount-stages "$stages" --icount-blocks "$blocks"
