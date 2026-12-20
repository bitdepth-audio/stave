# State, effects and errors: one way to do it

Bloom and stave plugins model anything with modes the same way, with
`crates/stave-machine`:

```text
step(&state, &event) -> Ok(Step { next, effects })   // a legal move
                     -> Err(Conflict { state, event, reason })  // a typed refusal
```

- **Pure step.** No clock, no I/O, no locks. Effects come back as data and
  one executor performs them (`Studio::apply` for the transport).
- **Finite and listed.** `Machine::states()` / `events()` list every state
  and event (a sample per variant for data-carrying ones). Every machine's
  tests run `check::total`, `check::reachable` and `check::returns_home`;
  scenarios run through `check::run` and assert the effects.
- **Any state, directly.** Fixtures start from a listed state; nothing has
  to be replayed (or a device opened) to reach it.
- **Typed refusals and errors.** Illegal moves are `Conflict`s, failures are
  per-domain enums (`thiserror`), never `String`, `let _ =` or a debug
  assertion. Text is produced at the edge (UI, API), where an error variant
  also picks the HTTP status.

## In place (2026-12-13)

| Machine | Where | Notes |
|---|---|---|
| `ActivityMachine` (transport) | `tools/bitdepth-daw/src/studio/activity.rs` | Replaces five hand-written guards and the `debug_assert`; effects `Halt`, `ReleaseProbe` run in `Studio::apply` |
| Dock `View` | `tools/bitdepth-daw/src/dock.rs` | Row / Alone(uid); invariant test |
| Editor `Sizing` | `crates/bitdepth-editor/src/sizing.rs` | Untried / Fixed / Resizable; resizes container before `onSize` |
| `DeviceMachine` (audio device) | `tools/bitdepth-daw/src/studio/device_state.rs` | Opening / Open { rig } / Failed { reason }; `Studio::device_event` keeps the device notice in step (opening a status, a failure an error); `/api/state` `device.state` |
| UI state snapshot + `UiCommand` | `tools/bitdepth-daw/src/ui_state.rs` | `GET /api/ui`, `POST /api/ui?do=…` |

Layout is checked computationally: `drawn_test::views_lay_out_without_text_collisions_at_every_size`
renders the views headless from 820×200 to 1920×1080 with long names and
fails on text over text or text cut mid-letter.

## Migration plan (ranked by user impact)

From the 2026-12-13 audits (core, UI, stave). Each step lands with its
machine's checks and a scenario test.

1. **Transport data into the enum**: `Recording { take, midi, tracks }`,
   `Capturing(Run)`, `Rendering(job, lent rig)`; drop `rec_tracks`,
   `midi_take`, `capture`, `job`, `Rig.playing/take/probe`.
2. **Typed studio errors**: replace `Studio.error: Option<String>` (35
   writers, last wins) with `StudioError` per domain plus a notices list;
   keep `HostError`/`CompileError` instead of stringifying; API status by
   variant (not everything 409); `RenderError::Cancelled` instead of the
   `"cancelled"` string compare.
3. **Silent failures that lose work**: safe-mode breadcrumb, crash marker,
   quit-time journal, stream thread spawn, ARA archive store, corrupt
   journal — each becomes a typed error the user sees.
4. **One insert state**: `InsertState { Loading, Loaded, Failed(OpenError),
   Blocked, Lingering(at), Reloading(path) }` keyed by uid, replacing
   `loaded`/`failed`/`lingering`/two `builds` maps.
5. **UI overlay enum**: one `Overlay` (settings, export, capture, about,
   chat, develop, picker, strip, dialogs) instead of seven `open: bool`;
   shortcuts gated on it (Delete no longer hits the hidden piano roll);
   `covered` derived from it after drawing.
6. **Gestures**: drags as one `Gesture` enum keyed by stable ids, released
   globally (pointer up, Escape, target gone).
7. **Draw-time effects**: widgets return effects, applied after drawing on
   a fresh snapshot, errors kept.
8. **Injectable clock and catalog; `StudioBuilder`** to construct any state
   without a device or disk; globals (`NO_AUDIO`, journals, streamer) owned
   by the studio.
9. **Stave**:
   - done: params missing from a state chunk now take their defaults
     (`stave-core/src/state.rs`, test `a_param_missing_from_the_chunk…`);
   - `param_enum!` generates a real `enum` with `TryFrom` (no clamping,
     no `.0 == 3`);
   - atomic load (claim, then apply, or roll back) and `Plugin::load ->
     Result`; a save never drops extra state silently;
   - wrappers drive `stave_model::Lifecycle` as a `Machine`;
   - one `apply_preset` for VST3/AU/controller with `PresetState::{Factory,
     Modified, Custom}`;
   - face `Interaction` enum (Idle/Hover/Drag/Menu) and typed binds;
   - value bars: the position line must not cross the value text
     (Contour `view/flat.rs:79-83`, Lucid `editor/controls.rs:127-130`),
     and `Scene::text_fit` with ellipsis; face laws to check text against
     fills and at param extremes.
10. **Session data**: `InputSource` enum (port / plugin / parked),
    `Freeze { Live, Frozen { file, start } }`, device `DeviceState` (done for
    open/failed: `DeviceMachine`; `input_problem` is still a string).
