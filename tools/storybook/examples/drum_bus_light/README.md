# Drum Bus light interface

Native implementation of the approved off-white / graphite / cobalt design. Uses Stave's `Part`, `Scene`, `Runtime`, parameter model and platform window; no web view or generated bitmap UI.

Run from the Stave repository:

```sh
cargo run --offline -p stave-storybook --example drum_bus_light
cargo run --offline -p stave-storybook --example drum_bus_light -- --screenshot
cargo test --offline -p stave-storybook --example drum_bus_light
```

The screenshot is written to `build/drum-bus-light.png` at 2× resolution. The native window is 1200×800 points.

## Interaction

- Drag knobs vertically; Shift makes adjustment finer. Double-click resets.
- Drag fader handles horizontally; wheel and keyboard arrows also adjust focused controls.
- Drag EQ nodes in two dimensions and crossover boundaries to adjust band splits.
- Select Full / Low / Mid / High. Each scope retains separate envelope and compressor settings.
- Drag the compression value wells vertically, including Attack and Release.
- Warm / Bite / Break changes the character preview.
- Preview Δ shows the simulated cleanup reduction; it does not play audio.
- A/B retains two parameter snapshots. Undo restores the preceding gesture. Preset arrows select Focused, Open or Heavy.
- The clean switch and global power control toggle their preview contributions.
- The output trim readout is draggable. Escape closes the prototype window.

## Scope

This is a functioning **UI prototype**, not an audio plugin yet. The spectrum, amplitude history, reduction, transfer curve and meters are deterministic illustrations responding to parameters. No signal is processed, measured or auditioned; settings are in memory for the window's lifetime. The UI labels this explicitly.

The prototype's model/controller and visualization equations are intentionally local. Production DSP, host automation/state persistence, true meters and detector behavior remain a separate implementation step.
