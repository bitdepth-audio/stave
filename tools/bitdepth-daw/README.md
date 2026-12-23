# Bloom

Bloom is a digital audio workstation for macOS, from Bitdepth Audio. It
records, arranges and mixes audio and MIDI, hosts VST3 and CLAP plugins,
and works with outboard hardware. It is built on the
[stave](../../README.md) plugin framework in this repository. The binary
is `bitdepth`; the app is `Bloom.app`.

## Features

- **Plugin hosting:** VST3 and CLAP plugins, and Audio Units, with their
  own editors. Plugin parameters can be automated.
- **The Bitdepth plugins:** the 26 Bitdepth plugins
  ([stave-plugins](https://github.com/bitdepth-audio/stave-plugins)) are
  listed first. The signed app carries them and installs them into
  `~/Library/Audio/Plug-Ins` on launch.
- **Amp models:** Replica plays NAM (`.nam`) amp and pedal models and
  impulse responses. Drop a model on a track and Bloom loads it into
  Replica. `tools/replica-train` trains Replica models from captures
  ([format](../../docs/replica-model-format.md)).
- **Capture:** Capture Hardware records the sweeps and training signals
  that turn a piece of outboard gear into an impulse response or a model
  (`crates/bitdepth-capture`; `bitdepth-capture` on the command line).
- **Outboard latency compensation:** a return track can run through
  outboard gear as a hardware insert. Bloom measures the round trip and
  compensates for it with the rest of the plugin delay compensation.
- **Recording and editing:** audio and MIDI tracks, returns with pre- and
  post-fader sends, clips with fades and crossfades, per-clip Transpose
  and Detune (pitch without a tempo change), a piano roll,
  automation lanes, bounce in place, freeze, and offline export.
- **Low-latency engine:** a real-time graph on CoreAudio that does not
  allocate on the audio thread, with parallel workers and device hot-plug
  (`crates/bitdepth-engine`, `crates/bitdepth-coreaudio`).
- **HTTP API:** the studio serves a local JSON API on
  `http://127.0.0.1:7350` (`--port` changes it; `--port 0` takes a free
  port, and the line `Bloom engine API at http://127.0.0.1:PORT`, printed
  once the API answers, says which). Everything the window does can be
  driven from it.
- **Scripts API:** `POST /api/script` (and `bitdepth script`, `bloom-mcp`'s
  `run_script`, and the built-in `⌘K` assistant's `bloom_script` tool) runs
  sandboxed JavaScript against Bloom's object model (`daw`, `Track`, `Clip`,
  `PluginInsert`, `daw.transport`, `daw.main`, `music`) with fuel/memory/time
  limits, `dry_run` previews, and atomic single-undo commits (`GET /api/script`
  returns the schema).
- **Headless:** `--headless` runs the studio without a window, and
  `--no-audio` without an audio device (silent; offline renders still
  work).
- **MCP:** `bloom-mcp` lets AI assistants build, arrange, mix and render
  Bloom projects over the Model Context Protocol. See
  [docs/mcp.md](../../docs/mcp.md).

The user guide is [docs/quick-start.md](../../docs/quick-start.md).

## Building from source

Bloom builds on macOS 11 or later on Apple silicon or Intel. You need the
Xcode command line tools (`xcode-select --install`) and
[rustup](https://rustup.rs). `rust-toolchain.toml` selects the Rust
version.

```sh
git clone https://github.com/bitdepth-audio/stave.git
cd stave
cargo build --release -p bitdepth-daw
```

The binary is `target/release/bitdepth`. Run it:

```sh
target/release/bitdepth                       # open the studio window
target/release/bitdepth devices               # list audio devices
target/release/bitdepth open --headless       # the API only, no window
target/release/bitdepth open --no-audio       # no audio device
target/release/bitdepth script song.js        # run a sandboxed JS script
target/release/bitdepth --help                # every option
```

To build `Bloom.app` (ad-hoc signed, in `build/`):

```sh
scripts/bundle-bitdepth-app.sh            # → build/Bloom.app
scripts/bundle-bitdepth-app.sh --open     # … and launch it
```

On Windows (under Git Bash) the download is a zip of `Bloom.exe`,
`bloom-mcp.exe` and the license, with no installer:

```sh
scripts/ship/windows-zip.sh               # → build/Bloom-<version>-windows-x86_64.zip
```

`scripts\ship\windows-verify.ps1 -Zip <that zip>` (PowerShell) unzips it
and checks the `Bloom.exe` inside end to end.

`Bloom.exe` is a GUI program: double-clicking it opens no console
window, and started from a terminal it prints there (`--help`,
`devices`, a headless run). cmd and PowerShell do not wait for a GUI
program: the prompt returns at once, Bloom's output lands after it, and
its exit code is not the shell's. To wait for it and get its exit code,
start it with `start /wait Bloom.exe open --headless` in cmd (then
`%errorlevel%`), or give it a pipe (`Bloom.exe --help | Out-Host` in
PowerShell; a script or Git Bash does already). A headless run started
from a terminal is still one of that terminal's programs: a Ctrl+C the
terminal sends them ends it. Where the terminal keeps the key to itself,
stop it with `taskkill /im Bloom.exe`.

The MCP server builds the same way: `cargo build --release -p bloom-mcp`
gives `target/release/bloom-mcp`.

### Plugins

Bloom finds plugins in `~/Library/Audio/Plug-Ins` and
`/Library/Audio/Plug-Ins` (`VST3/` and `CLAP/`). A build from source does
not include the Bitdepth plugins. To build and install them, clone
[stave-plugins](https://github.com/bitdepth-audio/stave-plugins) and install
the ones you want:

```sh
git clone https://github.com/bitdepth-audio/stave-plugins.git
cd stave-plugins
scripts/install.sh stave-replica-vst3 release   # one plugin, by crate name
scripts/bundle-all.sh                            # or all of them
```

Any other VST3 or CLAP plugin installed on the Mac works the same way.

## Builds and supporting development

Ready-built Bloom for macOS (Apple Silicon), Windows and Linux, with the
Bitdepth plugins inside, is sold at [bitdepth.audio](https://bitdepth.audio).
The Windows build is not code-signed, so SmartScreen warns the first
time it runs (More info → Run anyway). How the macOS downloads are
signed and notarized, and what has been verified, is in
[docs/shipping.md](../../docs/shipping.md#what-the-downloads-are).

- Buy Bloom ($19 early access, all 31 plugins): <https://bitdepth.audio/buy/>
- Sponsor development: <https://ryanbahan.gumroad.com/l/vtnywl>

## License

Bloom is free software, licensed under the GNU General Public License,
version 3 or (at your option) any later version. See [LICENSE](LICENSE).
This covers `tools/bitdepth-daw`, `tools/bloom-mcp`,
`tools/bitdepth-capture-cli` and the engine crates `crates/bitdepth-*`
except `crates/bitdepth-editor`, which is MIT like the stave framework
and the Bitdepth plugins. See the root [README](../../README.md#licensing).
