---
name: bloom-sketch
description: Write or change music in Bloom (Bitdepth's DAW) with the sketch shorthand. Use when the user asks for a beat, chord progression, bass line, song idea or loop in Bloom, or to change one that was sketched.
---

Use Bloom's `sketch` tool first. Use the single tools (`set_notes`,
`automate`, `set_mixer`, …) only for detail the shorthand cannot say.

```
tempo 96
Keys = Anvil
Keys chords Am7 Fmaj7 Cmaj7 G7
Bass bass A1 F1 C2 G1
Drums C1 X.....x.X.......|X.....x.X.......|X.....x.X.......|X.....x.X.......
```

- Work in the project that is open. For a new song, call `new_project` first.
- A new track needs an instrument, or it is silent. Pick one from
  `list_plugins` with kind `instrument`.
- Write every bar of every line. Patterns do not repeat by themselves.
- To change a part, send only that track, with all of its lines.
- Pass on any `warnings` that matter to the user.
- If sketch refuses because a clip was edited, ask the user before passing
  `replace: true`.
- Do not read the notes back with `get_state` unless something looks wrong.
