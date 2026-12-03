# Plugin development in Bloom

Bloom is where the Bitdepth plugins get played, so it is also where they
are developed. The loop: edit a plugin in the stave-plugins checkout, then
in Bloom press **Rebuild & reload** on its insert. The plugin is rebuilt,
installed, and reloaded on its track at the same slot, with its settings
and automation, while the session keeps playing. Around that loop Bloom
shows what a plugin developer needs to see: the build's output and errors,
each plugin's reported latency and tail, its DSP time, the validator and
bench results, and its parameters as the host sees them.

This document is the design. "Status" at the end says what is built.

## What exists already

- **Hosting.** `crates/bitdepth-plugins` opens a catalog entry as an
  `InsertProcessor` (engine side) and an `InsertControl` (main thread:
  params, state, presets, editor). `tools/bitdepth-daw/src/plugins.rs`
  keeps the controls (`MainThread<PluginHost>`), opens inserts the session
  has (`sync`, restoring state and values), and keeps a removed control
  alive for three seconds (`LINGER`) until the engine has retired its
  processor.
- **Graph.** Plugin nodes are named by insert uid (`graph::plugin(uid)`).
  The engine's compiler hands a kept node its running processor, and puts
  a new one in its slot when the description carries one.
- **Latency.** Processors report latency; the engine's PDC uses it
  (`Layout` keeps each node's latency and arrival). Before this work
  Bloom never showed it, so Contour's 2047 samples went unseen.
- **Safe mode** (`safe_mode.rs`). Opening a plugin writes a breadcrumb; a
  launch that finds it blocks that plugin until the user allows it again.
- **Tooling.** stave-plugins builds with `cargo build --release -p
  CRATE`, then `make_bundle` from `scripts/lib/bundle-common.sh` (bundle,
  moduleinfo.json, ad-hoc signature). `scripts/install.sh` adds the
  Steinberg validator and clap-validator and installs both formats with
  fresh inodes. The framework's `scripts/offload.sh macos` runs a command
  on the macOS build host (synced tree, build slots, `nice`, fetched
  results with `STAVE_OFFLOAD_FETCH`). The `stave` command
  (`tools/stave-cli`, from stave-host and stave-tools) runs `validate`
  (the suite, each check on a fresh instance) and `bench` (CPU against
  the real-time budget, reported against measured latency, output
  measures), with `--json` reports.
- **API.** `src/api.rs` serves the session on 127.0.0.1:7350.

## The reload

A running host cannot load new code from the same bundle path. The old
image stays mapped: a Rust dylib does not unload, and Core Foundation
caches bundles by URL. So Bloom never reloads from the installed path:

1. The build is installed where every host finds it
   (`~/Library/Audio/Plug-Ins/VST3/BitdepthX.vst3`), removed first and then
   copied, never copied over: a host that has the old binary mapped would
   have its pages poisoned (the same rule as stave-plugins'
   `fresh_install`).
2. Bloom makes a numbered copy for itself
   (`~/Library/Application Support/Bitdepth/Develop/Loaded/BitdepthX~N.vst3`).
   A new path is a new image. stave's Cocoa classes are already named per
   image (`stave-ui-cocoa`'s `define_class`), so two builds coexist in
   one process. The newest three copies are kept.
3. On the main thread, every insert of that plugin captures its state into
   the session (`Plugin::capture`: the plugin's state chunk plus its
   parameter values, including edits still queued). The host records that
   the plugin now opens from the copy (`PluginHost::load_from`) and closes
   each instance (`unload`: the control lingers as for a removal).
4. A normal rebuild follows. `sync` opens each insert again from the copy
   with the same uid, restoring its state through the same path as a
   project open. The graph gives the running node the new processor (a
   fresh processor now wins over a kept one), so the track never leaves
   the engine and PDC follows any new latency. Automation lanes are
   published to the new instance. The dock sees new labels and reopens
   the editor.

All instances of the plugin reload together, so the session never plays
two builds of one plugin. The insert's plugin id stays the installed path,
so the project file does not change and the next launch opens the
installed build, which is the same code.

**Cost.** Each reload leaves the old image in memory until Bloom quits,
a few MB per build. The audio thread sees one schedule swap, as for any
added insert. The new processor is opened and prepared on the main
thread, so nothing allocates on the audio thread. The new instance starts
with empty internal buffers (its delay lines and reverb tails), so the
reloaded track's tail restarts. A plugin whose latency changes shifts
PDC, which is audible as on any latency change.

**Failure.** The build fails: the job shows the compiler output and
nothing reloads. The new build fails to open: the insert shows as not
loaded, with the error. The new build crashes Bloom while opening: safe
mode's breadcrumb names the plugin, and the next launch blocks it
(unchanged: dev builds open through the same `guarded` call). A crash
while processing is not isolated today; see "Later".

An app update (`bundled_plugins.rs`) installs the plugins inside
Bloom.app over older ones at launch. Bundles a development build
installed are listed in `Develop/installed.json` and left alone.

## Builds

**Where.** The setting is Auto, Build host or This Mac.

- **Build host:** `scripts/offload.sh macos -- bash -c 'cargo build
  --release -p CRATE && source scripts/lib/bundle-common.sh &&
  make_bundle CRATE release build vst3'` in the plugins checkout, with
  `STAVE_OFFLOAD_FETCH=build/BitdepthX.vst3`. The heavy work runs on the
  Mac mini, and the bundle comes back. offload.sh syncs the checkout into
  one of the host's shared slots.
- **This Mac:** the same pair under `nice -n 10`, with the bundle written
  to `Develop/Builds`.
- **Auto:** the build host when it can build there, else this Mac, and
  the log says why. It cannot build there when no `STAVE_MACOS_HOST` is
  configured, or when the checkout is linked to a local framework
  (`scripts/link-framework.sh` writes a `[patch]` with a path the host
  does not have). When offload cannot reach the host (status 255), Auto
  falls back to this Mac.

The build step leaves out the format validators that `install.sh` runs:
they are a separate job, so the build-and-listen loop stays short.
Bloom's own `CARGO_TARGET_DIR` is never passed down, and PATH gains
`~/.cargo/bin` and Homebrew, because an app started from the Finder has
neither.

**Which plugins.** Every insert whose bundle name matches a crate in the
checkout can be developed. The match uses `bundle_name()`, ported from
`bundle-common.sh` (`stave-multiband-comp-vst3` → `BitdepthMultibandComp`).
The checkout defaults to `~/projects/stave-plugins`, and the framework
checkout to the one Bloom was built from. Both are set in prefs
(`develop` in `prefs.json`). `pinned` (crate names) is reserved for
listing chosen plugins first.

**Jobs.** A job is a list of steps run on its own thread: commands, and
work done in Bloom such as installing. Command output streams line by
line into the job's log, without colour codes. Every command runs in its
own process group, and Cancel signals the group. One job of a kind runs
per insert at a time. The last 50 finished jobs are kept, each with its
last 20,000 log lines.

## Dev surfaces

| Surface | Where | Source |
|---|---|---|
| Latency per insert | mixer Inserts slot (samples, amber at ≥ 1024; hover: ms), Develop window, `/api/state` `plugin_latency` | engine `Layout::latency(node)`, which follows reconfigures |
| Build output and errors | Develop window log, `/api/develop/job?id=N&from=L` | job log |
| Validate | Develop window, `/api/develop/validate` | `stave validate BUNDLE --rate R --block B --json`, run in a child process |
| Bench (offline DSP time, latency reported against measured) | Develop window, `/api/develop/bench` | `stave bench … --seconds 3 --json` |
| Tail | later: show `Processor::tail` beside latency | engine |
| Live DSP time per plugin | later: per-node time in the engine's stats | engine |
| Parameter inspector (raw normalized values, ids, flags) | `/api/plugin?uid=` today; window later | `plugin_view.rs` |

Checks run on the bundle the insert plays, at the session's rate and
block size, in a child process, so a plugin that crashes under test takes
only the checker down. The `stave` command comes from `$STAVE_BIN`, then
PATH, then `target/release/stave` in the framework checkout. **Build
tools** builds the last one (`cargo build --release -p stave-cli` under
`nice`).

## Entry points

- **Window:** ☰ → Develop plugins… (⌘⌥D). It has the plugins source
  folder, where builds run and whether the checker is built. Below that,
  every insert with its latency and the buttons **Rebuild & reload**,
  **Reload** (from the installed bundle, after building some other way),
  **Validate** and **Bench**. Then the jobs, with Cancel, and the selected
  job's log.
- **API:** `GET /api/develop`, `GET /api/develop/job?id=N[&from=L]`,
  `POST /api/develop/{build,validate,bench,reload}?uid=ID`,
  `POST /api/develop/tools`, `POST /api/develop/cancel?id=N`,
  `POST /api/develop/settings?plugins=&framework=&builds=auto|host|local`.
  An agent can edit a plugin, then build and reload it, bench it and read
  the result without the window.

User-facing text says Bitdepth (for example "plugins source" and "plugin
checker"). Stave appears only in code, paths and raw tool output.

## Later

- **Out-of-process dev instances.** Run a plugin in development in a
  helper process, with audio over shared memory, so a crash in `process`
  costs a dropout instead of the session. This is the real safety step
  past safe mode, at the price of a block of latency.
- **Tail and live DSP time** in the inserts list (engine per-node timing,
  off the audio thread's hot path: a cycle counter per node, read by the
  stats thread).
- **Parameter inspector** in the window: raw normalized and plain values,
  ids, flags (hidden, read-only, program, automatable), live while
  playing.
- **Watch mode:** rebuild when a file under `plugins/NAME` changes.
- **CLAP reload** (Bitdepth plugins are listed as VST3, so not yet needed)
  and the format validators (Steinberg, clap-validator) as a third check.
- **Restore the shipped plugin:** remove a bundle from `installed.json`
  and reinstall it from Bloom.app.

## Status (first slice)

Built: latency in the inserts list, the window and `/api/state`; Rebuild &
reload (both build places, the fallback, install, numbered copy, reload
of every instance in place); Reload from the installed bundle; Validate;
Bench; Build tools; the Develop window; `/api/develop/*`; the update guard.
Not built: the items under "Later".
