# compat: the host-pass results

Every Bitdepth plugin and Bloom, played in the DAWs buyers use. Each cell
is one plugin × host × OS × format, with a recorded pass, a recorded
failure, or "untested" and the reason (FRAMEWORK.md F-DAW). The
host-pass pipeline writes everything here; nothing is typed by hand.
`scripts/check-compat.sh` gates it: every result names the ctrl run that
recorded it, and `matrix.json` must be exactly what
`scripts/compat.py merge` makes of `results/`.

```text
compat/
  results/<host>/<os>/<format>/<plugin>.json   one cell
  evidence/<host>/<os>/<format>/<plugin>/…     its log, diff, residual (≤ 200 KB a cell)
  matrix.json                                  every cell, merged (bitdepth.audio/compatibility reads it)
```

Hosts: `reaper`, `bloom`, `live`, `logic`, `bitwig`, `fl-studio`. OSes:
`linux`, `macos`, `windows`. Formats: `clap`, `vst3`, `au` (macOS only).

## A result

```json
{
  "schema": 1,
  "plugin": "kiln",
  "plugin_version": "<stave-plugins commit>",
  "host": "reaper",
  "host_version": "7.29",
  "os": "linux",
  "os_version": "Ubuntu 24.04",
  "format": "clap",
  "result": "pass",
  "steps": [
    {"step": "scan", "result": "pass", "ms": 412, "message": ""},
    {"step": "instantiate", "result": "pass", "ms": 38, "message": ""},
    {"step": "editor", "result": "pass", "ms": 220, "message": ""},
    {"step": "automate", "result": "pass", "ms": 5, "message": ""},
    {"step": "state", "result": "pass", "ms": 610, "message": ""},
    {"step": "bounce", "result": "pass", "ms": 3010, "message": "residual peak -200.0 dBFS"},
    {"step": "unload", "result": "pass", "ms": 12, "message": ""}
  ],
  "run": "ctrl:run/bitdepth-audio/host-pass-…",
  "date": "2026-12-22",
  "evidence": ["evidence/reaper/linux/clap/kiln/host.log", "evidence/reaper/linux/clap/kiln/diff.json"]
}
```

- **Steps**, in this order, each once: `scan`, `instantiate`, `editor`
  (open and close), `automate` (the case's ramp), `state` (save the
  project, reopen it, the params read back equal), `bounce` (offline,
  nulled against stave-host's reference by `stave compat compare`),
  `unload`. A step is `pass`, `fail` or `skipped` (it could not run: an
  earlier step failed).
- **result** follows from the steps: `pass` when all seven passed, `fail`
  when any failed (the matrix names the first), `untested` with a
  `reason` (no licence, no machine for the OS) when no step decided.
- **attempts** (optional): earlier attempts of the same run, each
  `{"result", "steps"}`. A failing cell is tried once more and both
  attempts are kept.

## The case a host plays

`stave compat case PLUGIN --out case.json` generates it from the
plugin's metadata: 48 kHz, 512-frame blocks, a 4 s log sweep plus pink
noise (an effect) or a fixed note schedule at MIDI velocities, k/127, as
a DAW sends them (an instrument), then silence for the tail; one param
ramped from its default halfway to its farther end, held per block, each
point with its value and normalized position (a host's CLAP envelope
holds the value, its VST3 envelope the normalized position). `stave
compat reference` plays it through stave-host; `stave compat compare
REFERENCE BOUNCE --case case.json` nulls a host's bounce against it, and
fails a reference or bounce holding NaN. The budget is a residual peak
of −90 dBFS, or, for a plugin that declares non-determinism, a residual
RMS 60 dB under the reference's (`--budget relative:-60`).

## Running the pass

`ci/host-pass.yaml` is the pipeline (`ctrl pipeline ci/host-pass.yaml
--rev <stave commit> --follow`). Its Linux leg builds every stave-plugins
plugin at its pinned framework, stages each as `SLUG.clap` and
`SLUG.vst3`, and runs `scripts/host-pass.py` (scripts/host-pass/linux.sh);
scripts/host-pass/commit.sh commits compat/ on a `compat/…` branch of
main, which lands through the gate. Today the leg plays two hosts
(HOST_PASS_HOSTS, default `reaper bloom`):

- REAPER (pinned in ci/tools.sh, `install reaper`) under Xvfb with its
  dummy audio device at the case's rate and block:
  scripts/host-pass/reaper.lua runs the seven steps as a ReaScript, each
  in a fresh configuration with only the one plugin on its paths.
- Bloom, built from the same stave commit (`bitdepth open --no-audio`),
  each step asked for over its local API, with a fresh HOME whose
  `~/.clap` or `~/.vst3` holds only the one plugin, at 120 BPM as
  stave-host's reference and REAPER play; the bounce is the track's
  stem, 32-bit float.
  On Linux its window is an X11 one under Xvfb (plugin editors are X11
  windows), with the libraries `ci/tools.sh install bloom-window` adds to
  the session image; the editor step opens the plugin's editor in the
  dock and shrinks it back.

Every stave-plugins landing is a release, and queues the pass (the
`host-pass` queue, from ci/stave-plugins/land.yaml's `then`). After the
cells are published, scripts/host-pass/threads.py files a thread on
bitdepth-audio.work, tagged `work` and `compat-fail`, for each failure
the run recorded that no open `compat-fail` thread names (by its result
file). It files one thread per plugin, host, OS and failing step, or one
for the whole host and OS when four plugins or more fail the same step,
and at most six a run.

A cell that fails is played once more, and both attempts are kept.
`scripts/compat.py summary` lists the tallies and every cell that did
not pass.

One cell by hand, for a plugin under work:

```sh
ci/tools.sh install rust alsa reaper
ci/tools.sh run scripts/host-pass.py reaper --stave target/release/stave \
  --bundles DIR --format clap --plugin kiln --plugins-version local \
  --run ctrl:run/local --compat /tmp/compat --work /tmp/host-pass
```

For Bloom, `bloom --bloom target/release/bitdepth` in place of
`reaper` (and `cargo build --release -p bitdepth-daw --bin bitdepth`).

(`--compat` names a scratch copy of compat/: the store takes only what
a pipeline run recorded.)
