# Perf watcher

Each night on the reference Mac (the M1 mini), a user `launchd` agent,
`com.bitdepth.stave-perf-watch`, runs `nightly.sh`: at the first half-hour slot
from 01:00 to 05:30 whose 1-minute load is under 3 and where nothing uses
audio (no CoreAudio power assertion in `pmset -g assertions`, the owner's
Bloom at `~/bin/bloom/bitdepth` not running unless with `--no-audio`, no
other DAW open; checked again once the bench lock is held), and later slots
that night skip, it

1. fetches `origin/main` into its own checkout, `~/reduce/watch/stave`, and
   builds `bitdepth-bench` release there (its own `target/`);
2. holding the machine's bench lock (`~/reduce/bench.lock`), runs
   `scripts/bitdepth-bench-history.py --check --headroom`: block times
   (worst block, p99.9, late blocks, mean), the headroom search, and CPU,
   cycles and instructions per block, against the last entry of
   `~/reduce/watch/history/{history,headroom}.jsonl`, appending tonight's;
3. runs the Apple Silicon instruction checks, `scripts/icount.sh check`
   (DSP stages) and `ICOUNT_SUITE=blocks scripts/icount.sh check` (engine),
   against the committed baselines;
4. appends a line to `~/reduce/watch/history/nightly.jsonl` and keeps the
   night's log in `~/reduce/watch/logs/`;
5. on any regression beyond its spread, `issues.py` opens or comments on one
   GitHub issue per regressed dimension ("perf watch: worst block (max)
   regressed", ...) with the table. Without an authenticated `gh`, the tables
   go to `~/reduce/watch/reports/regressed-<night>.md` and a silent notification says
   so.

It runs the engine headless (no audio device, no window, no other DAW) and
touches nothing outside `~/reduce/watch`.

    scripts/watch/install.sh             # install or update the agent (copies the scripts to ~/reduce/watch/bin)
    scripts/watch/install.sh --remove
    WATCH_FORCE=1 ~/reduce/watch/bin/nightly.sh   # a run now, by hand
    launchctl print gui/$(id -u)/com.bitdepth.stave-perf-watch

## Enabling issue filing

The watcher never logs in or creates a credential. One of, on the mini, as
its user:

- `gh` in user space, logged in: download the macOS arm64 zip from
  <https://github.com/cli/cli/releases>, put its `bin/gh` in `~/.local/bin`,
  then `gh auth login` (GitHub.com; an account or token that can open issues
  on bitdepth-audio/stave). `gh auth status` must succeed.
- or, without `gh`, a fine-grained token limited to `bitdepth-audio/stave`
  with Issues: read and write, in the login keychain:
  `security add-generic-password -s stave-perf-watch -a "$USER" -w`
  (it asks for the token). `issues.py` reads it with `security
  find-generic-password -s stave-perf-watch -w` and files through the REST API.

Optional: a `perf-watch` label in the repository; issues get it when it exists.
