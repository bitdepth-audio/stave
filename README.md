# stave

A from-scratch Rust framework for VST3, CLAP and Audio Unit plugins, and a
transparent host for analysing them. No JUCE, no `nih-plug`, no C or C++
SDKs: the ABIs are written by hand, and testing, measurement and
observability are built into every layer.

**Documentation: <https://bitdepth-audio.github.io/stave/>** — getting started,
tutorials, concepts, how-tos, the part catalogue, and the API of every
crate. The site is built from this repository on every push to `main`:
its articles are doctests of the `stave-guide` crate, its reference pages
are generated from the code, and nothing on it is written twice.

## In this repository

- `crates/` — the framework. A plugin depends on `stave` alone.
- `examples/tilt` — Stave Tilt, a one-knob tilt EQ: the worked example.
- `examples/pluck` — Stave Pluck, a plucked-string instrument: the worked
  example of an instrument.
- `tools/` — `stave` (`tools/stave-cli`: every command on the command line
  and as an MCP server, the agent API), `stave-play` (windowed host), the
  storybook, and the docs site generator.
- `tools/bitdepth-daw` — Bloom, a DAW for macOS built on the framework
  ([README](tools/bitdepth-daw/README.md)), with its engine in
  `crates/bitdepth-*` and its MCP server in `tools/bloom-mcp`.
- `crates/stave-guide` — the guide's articles, in Markdown.
- `OVERHAUL.md` — the project's working ledger.
- `DSP.md` — the DSP roadmap: models, verification loops and profiling.
- `FRAMEWORK.md` — the framework roadmap: formats, hosts, shipping, GUI and
  MIDI, and where stave stands against JUCE.

The plugins built on Stave live in
[stave-plugins](https://github.com/bitdepth-audio/stave-plugins).

## Quick start

```sh
bash scripts/install.sh stave-tilt-vst3 release   # build, bundle, validate, install Tilt
cargo run -p stave-tilt-vst3 --features standalone # Tilt as its own app (Tab: audio settings)
scripts/package.sh stave-tilt-vst3                 # the signed download strangers install
scripts/gates.sh                                  # what every commit runs
scripts/affected.sh                               # only the gates your change affects
scripts/docsite.sh                                # the docs site, into target/site
```

## Licensing

The repository holds code under two licences:

- **MIT** ([LICENSE](LICENSE)): the framework, every `stave-*` crate,
  the examples and the stave tools, and `crates/bitdepth-editor` (the
  plugin-editor embedding that `stave-play` also uses). Plugins built on
  the framework, including those in
  [stave-plugins](https://github.com/bitdepth-audio/stave-plugins), stay MIT.
- **GPLv3 or later** ([tools/bitdepth-daw/LICENSE](tools/bitdepth-daw/LICENSE)):
  Bloom, the DAW. That is `tools/bitdepth-daw`, `tools/bloom-mcp`,
  `tools/bitdepth-capture-cli` and the engine crates `bitdepth-engine`,
  `bitdepth-coreaudio`, `bitdepth-midi`, `bitdepth-plugins`,
  `bitdepth-capture` and `bitdepth-update`.

Each crate's `Cargo.toml` names its licence. Dependencies run one way:
the GPL crates use the MIT ones, and no MIT crate depends on a GPL crate,
so using the framework never brings the GPL in. `deny.toml` allows
GPL-3.0-or-later only for the crates listed above.
