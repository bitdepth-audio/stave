# Agents working on stave and Bloom

This repository holds the stave plugin framework (MIT) and Bitdepth's DAW,
Bloom (`tools/bitdepth-daw`, GPLv3), with its engine crates
(`crates/bitdepth-*`). Work arrives as threads on the ctrl board
`bitdepth-audio.work` (project `bitdepth-audio`) and is run by `ci/work.yaml`.

### Taking work

A thread states an outcome and a "done when". Own it through landing on
`main`.

- **Read first.** The thread and its replies (`ctrl board bitdepth-audio.work
  --thread <ref>`), the code it names, and `git log` for the area.
- **Reproduce before fixing.** A bug fix starts with a failing test that
  shows it (Bloom's tests live beside the code, e.g.
  `tools/bitdepth-daw/src/*_test.rs`); the fix makes it pass.
- **Design first for mechanisms.** A new kind of thing (a file format
  field, an API route, a processing stage, a thread or lock) gets a short
  reply tagged `design` (the outcome, what exists already, the mechanism,
  its real-time cost, how it fails) and the run ends; build what the lead approves on the thread. A bug with an obvious cause needs no design.
- **Real-time rules.** Nothing on the audio thread allocates, locks, logs or
  does I/O. New processing reports its latency and tail.
- **macOS-only paths.** Workers are Linux. Code behind `cfg(target_os =
  "macos")` (Core Audio, Audio Units, the app bundle) can't be run here:
  keep the logic in portable, tested functions and say on the thread what
  still needs checking on a Mac. To build a branch on the mini, use
  `STAVE_OFFLOAD_COMMIT=<rev> scripts/offload.sh macos -- …`, never a
  hand-made `rsync -a` copy: kept mtimes let cargo link crates built from
  another branch.
- **Egress.** A work instance reaches only the hosts `ci/work.yaml`
  declares for its worker; any other host raises an egress-refused alert
  on the board. Read a file from GitHub with `curl -H 'Accept:
  application/vnd.github.raw'
  https://api.github.com/repos/<owner>/<repo>/contents/<path>` or a `git
  clone`, not raw.githubusercontent.com (`gh` isn't installed; that host
  and PyPI are declared for stave-plugins' `scripts/prepare.sh`, which
  Splinter's build and the host pass need, not for reading). Read an
  image's channels and digests with `ctrl get ctrl:image/<name>` and its
  events with `ctrl events ctrl:image/<name>`, not the registry
  (`box.tail44c8d6.ts.net:8080`); only the `image` queue (`ci/image/`)
  talks to the registry. A host a thread really needs goes in
  `ci/work.yaml`, with its test in `scripts/tests/test_work_egress.py`.
- **Three repositories.** stave (framework and Bloom) is at `/src/stave`;
  bitdepth-audio/stave-plugins (the instruments and effects) is at
  `/src/stave-plugins`; bitdepth-audio/bitdepth.audio (the website, GitHub
  Pages) is at `/src/web`, gated by `python3 _build/verify_site.py`.
- **Landing.** Commit on a branch named `work/<CTRL_WORK_THREAD id>` (the
  id after `ctrl:message/`, e.g. `work/m-1a2b3c4d`) in every repository,
  write `branch=work/<CTRL_WORK_THREAD id>` and `land=yes` to the file
  `CTRL_OUTPUT` names (`plugins_branch=` and `plugins_land=yes` for
  stave-plugins, `web_branch=` and `web_land=yes` for bitdepth.audio).
  The name is how ctrl ties the landing to the thread, so its failures
  return there. The gate merges the commit onto main as it is then; a
  conflict comes back to the thread. Before `land=yes`, run
  `ci/checks.sh` on the commit: the gate's build, clippy (Linux and
  Windows) and MSRV commands on it merged onto current main. The checks
  step runs it again and refuses the entry before it takes a gate turn.
  The checks step and then the gate
  (`ci/land.yaml`) decide; a red result comes back to the thread.
- **Evidence.** Reply with what changed, the test that proves it, and the
  commit. Post `owner-action` only for what the owner alone can do (an
  account, a purchase, listening to audio).
- Never commit machine-local files: `.githooks/` changes, `*.before-hygiene`.
