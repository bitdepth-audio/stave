# Bloom MCP server

`bloom-mcp` lets AI assistants (Claude Code, Claude Desktop, or any MCP
client) build, arrange, mix and render Bloom projects. It ships inside the
app at `Bloom.app/Contents/MacOS/bloom-mcp` and speaks MCP over stdio
(JSON-RPC 2.0, protocol versions 2025-11-25, 2025-06-18, 2025-03-26 and
2024-11-05).

## Connect

**Claude Code**

```sh
claude mcp add bloom -- /Applications/Bloom.app/Contents/MacOS/bloom-mcp
```

**Claude Desktop**: open Settings → Developer → Edit Config and add this to
`claude_desktop_config.json`, then restart Claude Desktop:

```json
{
  "mcpServers": {
    "bloom": { "command": "/Applications/Bloom.app/Contents/MacOS/bloom-mcp", "args": [] }
  }
}
```

`bloom-mcp --print-config` prints both snippets with the right path for
the copy you are running. Any other MCP client works the same way: the
command is the binary, with no arguments.

Then ask for music, for example: *"Make a new Bloom project in
~/Music/Bitdepth/Night Drive at 96 BPM: a MIDI track with Apple's DLS synth
playing a 4-bar C–Am–F–G progression, a bass line under it, then render the
mixdown and tell me its loudness."*

## Which Bloom it drives

- **Bloom is open:** it drives that window's session (the app's API on port
  7350). You see every edit happen, and `play` plays out loud.
- **Bloom is not open:** on the first tool call it starts Bloom headless
  (no window) on port 7351 and stops it when the assistant closes the
  server. A headless Bloom:
  - has **no audio device**, so nothing is ever played aloud and it never
    competes with the app for your interface. Renders are offline and work
    as usual.
  - keeps its settings in `~/Library/Application Support/Bitdepth/Headless`,
    apart from the app's.
  - starts on a scratch project in a temporary folder. Call `new_project`
    with a folder (or `save_project` with `dir`) to keep the work.
  - stops on exit without saving, so call `save_project` first.

It looks for Bloom in this order: the app it ships inside, then
`/Applications/Bloom.app`, then `~/Applications/Bloom.app`, then a
development build (`target/release/bitdepth`). If it finds none, every tool
returns an error saying so.

| Flag | Meaning |
| --- | --- |
| `--port N` | Where the Bloom app listens (default 7350). |
| `--launch-port N` | Where a headless Bloom started by the server listens (default 7351). |
| `--attach` | Only use a running Bloom; never start one. |
| `--bloom PATH` | Start this Bloom binary. |
| `--profile DIR` | The headless Bloom's settings folder. |
| `--with-audio` | Let the headless Bloom open the Mac's audio device. |
| `--print-config` | Print the Claude Code and Claude Desktop setup. |

The headless start is just `Bloom open --headless --no-audio --profile DIR
--project DIR --port N`, and you can run that yourself.

## Tools

| Tool | What it does |
| --- | --- |
| `bloom_status` | Connection, open project, audio device, transport, Bloom's message. |
| `get_state` | Compact JSON: tempo, meter, loop, tracks (mixer, plugins, sends, automation), clips in beats; `include_notes` lists every note. |
| `describe_arrangement` | Plain text: a bar-by-bar timeline per track, mixer, plugins, clips, notes grouped by beat. |
| `new_project` / `open_project` / `save_project` | Projects (`save_project` with `dir` is Save As). |
| `undo` / `redo` | Bloom's undo history. |
| `add_track` / `delete_track` | MIDI, audio or return tracks (deleting a group deletes what is in it). |
| `group_tracks` / `ungroup_tracks` | Group tracks into a new group track (Ableton's ⌘G: a bus with its own fader, plugins, sends, mute and solo; nested groups work), or dissolve groups, the freed tracks getting their earlier output back. One undo step each. |
| `set_mixer` | Volume, pan, mute, solo, sends; `track: "main"` sets the main fader. |
| `automate` | Volume, pan, send or plugin-parameter envelopes, in natural units (dB, −1…1, 0…1); a plugin parameter by name or index (`plugin_param`). |
| `list_plugins` | Installed plugins (Bitdepth's first), instrument or effect. |
| `add_plugin` / `remove_plugin` / `bypass_plugin` | Plugins by name (`"Anvil"`, `"DLSMusicDevice"`) or id. |
| `get_plugin` | A plugin's parameters (index, name, unit, normalized value, the plugin's display text) and its factory presets. |
| `set_param` / `set_preset` | A parameter (by name or index) to a normalized 0…1 value, read back from the plugin; a factory preset by name or index. |
| `list_models` / `play_amp` | NAM and Replica amp models Bloom finds, and playing one (and/or a cabinet IR) through Replica on a track or a new one. |
| `sketch` | Chords, bass and drums on several tracks from a few lines of shorthand, in one undo step (see below). |
| `add_midi_clip` / `set_notes` | MIDI clips with notes as `{beat, length, note: "C3" or key: 60, velocity}`. |
| `import_audio` | An audio file as a clip on an audio track or a new one. |
| `move_clip` / `split_clip` / `duplicate_clip` / `delete_clip` | Arranging. |
| `trim_clip` / `set_fades` / `crossfade_clips` | Clip edges in song beats (MIDI or audio); audio fades in seconds; a seamless crossfade into the next audio clip. |
| `get_routing` / `set_routing` | The interface's ports; a track's input, output (a port or `main`) and monitoring. |
| `arm_track` / `record` | Record-arm audio and MIDI tracks; record onto the armed tracks from the start marker until `stop`. |
| `set_tempo` / `set_time_signature` / `set_loop` | Musical time. |
| `play` / `stop` / `locate` | The transport. |
| `render` | Offline export (song, loop or a beat range; stems; 24-bit or 32-bit float; normalize to −1 dBTP). Returns the file paths and the mixdown's integrated LUFS and true peak. |
| `bounce_track` / `freeze_track` | Bounce in place, or freeze and unfreeze. |
| `run_script` / `script_api` | Run sandboxed JavaScript over Bloom's DAW object API (`daw`, `Track`, `Clip`, `PluginInsert`, `daw.transport`, `daw.main`, `music`, `args`) in one atomic undo step with `dry_run` preview and full rollback on error; inspect the Scripts API schema. |

Conventions the tools share:

- **Time** is in beats (quarter notes) from the song start: beat 0 is bar 1,
  and in 4/4 bar N starts at beat 4·(N−1). Note beats count from the
  clip's start.
- **Note names** follow Bloom's piano roll: **C3 = MIDI 60** (middle C).
- **Ids:** tools return track ids, clip ids and plugin uids, and later
  calls take them. Tracks can also be named by their exact name.
- **Tempo changes:** MIDI clips and their notes are kept in beats, so they
  stay on the grid when the tempo changes. Audio clips keep their length in
  seconds (their sound is unchanged), so they span more or fewer beats.
- **Errors:** a bad argument or anything Bloom refuses comes back as a
  tool error carrying Bloom's message, for example `no clip 12 (clips: 1, 2)`.

## Sketching

`sketch` turns shorthand into tracks, clips and notes in one call:

```
tempo 96
Keys = Anvil
Keys chords Am7 Fmaj7 Cmaj7 G7
Bass bass A1 F1 C2 G1
Drums C1 X.....x.X.......
```

- Sketches are in 4/4 and start at bar 1. Lines starting with `#` are
  skipped, and a name with spaces goes in quotes.
- `chords` and `bass` take one entry per bar; `-` is a bar's rest. Chord
  names are case-sensitive (`CM7` is major, `Cm7` minor). There are no
  slash chords.
- A drum line is a note and its steps: `X` loud, `x` soft, `.` rest. A bar
  is 16 steps, or 8 steps in all make one bar of eighths. `|` is ignored.
  Patterns do not repeat by themselves.
- `Name = Plugin` adds an instrument to a track that has no plugin.
- Sending a track again replaces its sketched clip and leaves other tracks
  alone. A clip edited since, or one `sketch` does not remember making (the
  server was restarted, say), is refused unless `replace` is true.
- One call takes up to 3,000 notes. An error changes nothing; a failed
  render keeps the notes.

**Claude Code plugin:** `tools/bloom-mcp/claude-plugin` sets up this server
and a short skill that reaches for `sketch` first. Try it with
`claude --plugin-dir tools/bloom-mcp/claude-plugin`. `BLOOM_MCP` names
another `bloom-mcp`, such as a development build. If you already added the
server with `claude mcp add bloom`, remove that one first.

## Troubleshooting

- **"Bloom is not installed"**: install Bloom.app in /Applications, or
  pass `--bloom PATH`.
- **A render is silent** (`render` adds a note): give MIDI tracks an
  instrument as their first plugin, unmute them, and raise Main.
- **Logs:** the server and the headless Bloom write to stderr. Claude
  Desktop keeps these in `~/Library/Logs/Claude/mcp-server-bloom.log`.

## Development

- **Build:** `cargo build -p bloom-mcp`. The source is `tools/bloom-mcp`.
  It drives Bloom's local HTTP API (`tools/bitdepth-daw/src/api.rs`;
  `curl localhost:7350/` lists every route).
- **Tests:** `cargo test -p bloom-mcp` covers JSON-RPC framing, the
  argument and reference handling, and a snapshot of `tools/list` in
  `tools/bloom-mcp/tests/snapshots/tools_list.json`. After an intended
  change to the tools, accept the new snapshot with `UPDATE_SNAPSHOTS=1`.
- **End-to-end test:** this starts a headless Bloom on a free port with a
  temporary profile, then runs a whole session down to a non-silent
  render. Nothing is played aloud.

  ```sh
  cargo build -p bitdepth-daw && cargo test -p bloom-mcp -- --ignored
  ```

- **Release:** `scripts/ship/build-release.sh` copies `bloom-mcp` into
  `Bloom.app/Contents/MacOS/`, and the signing scripts sign it before the
  app.
