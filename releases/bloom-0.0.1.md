Bloom 0.0.1 (early access)

Bloom is in early access: builds come from main and update inside the app. This file is what changed for people using it, newest first; each line names the commit that made it. The site's changelog (bitdepth.audio/changelog/) is generated from this file and the stave release notes beside it.

2026-12-20
- The audio device opening on its own thread shows as "opening", not as an error, and a device that fails or disappears says which (47cc8edb).

2026-12-18
- Group tracks: Track › Group Tracks (⌘G) and Ungroup Tracks (⌘⇧G), multi-select with ⇧-click and ⌘-click, groups that fold away in the arrangement and the mixer (cea3c523), with solo, mute, delay compensation and renders through the group (7f6d2eea), and the same over the HTTP API, bloom-mcp and the Scripts API (437a3c98).
- A sandboxed JavaScript Scripts API and a localhost HTTP API gateway (20991281).
- Plugin editors no longer starve Bloom's own window of redraws (ae44d941).
- Sideways scrolling and clipped panels fixed in Devices, Effects and the Mixer (8049428e).

2026-12-16
- Per-note expression: Bloom plays and records MPE and MIDI 2.0 controllers per note (b5657b9c), the piano roll draws and edits each note's pitch, timbre and pressure (e5cff291), and the API and bloom-mcp read and write it (9f35d44f).
- ARA 2 for Melodyne, plugin editors that resize, and layouts that don't collide (c1692c54).
- Ask the chat by voice (e61740c5).
- A take that can't be written (a full disk) stops at once and keeps what it recorded, instead of showing "recording" until Stop (85b78038).
- Loading an amp model into a Replica keeps its knobs (0b76b3ab).
- Windows and Linux downloads: the Bitdepth plugins bundled, a Linux tarball and a self-contained Windows zip (ed86059a).
- The engine and the DSP core are faster on every platform, with gates on dropouts and headroom (e7b1fb68).

2026-12-09
- Bloom on Windows and Linux: audio devices, MIDI input and plugin editors (15f6f9d2).

2026-12-03
- Bloom and its engine crates are on main, public under GPLv3: real-time hosting of VST3, CLAP and Audio Units, crash recovery, plugin safe mode and opt-in crash reports (110d0d89).
