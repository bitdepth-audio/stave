# Ableton Live set import

Bloom imports `.als` files saved by Live 10, 11, and 12 through the portable
`projects::als` reader. The reader accepts Live's gzip XML files and raw XML
fixtures. Import creates a new project folder and writes `Import report.txt`;
it does not write into an existing project.

## Current mapping

The first implementation maps arrangement audio and MIDI tracks, group and
return tracks, group parentage, track name/colour/mute/solo, volume and pan,
clip position, MIDI notes (pitch from each `KeyTrack`), audio clip
transpose/detune and static clip gain, sends to return tracks, track volume
and pan automation, and the first tempo and meter. Audio is copied beside the new session under
`Samples/Imported/`. Audio clip duration and source offset are converted from
beats to seconds at the imported tempo; the song start remains in beats.

The report names material that needs review: missing media, warped clips,
clip fades, later tempo or meter changes, Session View clips, automation
of anything but track volume and pan, racks, VST2 plugins, devices with no
installed match, and device state that cannot be mapped. Unmapped
material is not silently described as imported.

## Runtime cost

Parsing, media copying, project creation, and reporting run on the caller's
thread while the project is imported. Clip gain is stored in dB and converted
to linear gain when the graph is built. Playback uses one precomputed
multiplier per clip sample, with no allocation, lock, logging, or I/O on the
audio thread. The playlist has no added latency or tail.

## Validation

The checked-in, generated gzip fixtures cover Live 10, 11, and 12 and compare
the mapped session subset with `fixtures/expected.json`. These validate the
reader and mapper against the schema represented by the fixtures; they are
not exports made by Ableton Live. Real sets from each Live version would give
additional format coverage.

## Device mapping table

When the matching Bitdepth plug-in is installed, the importer uses these
nearest matches:

| Live device | Bloom target |
|---|---|
| Utility | Meridian |
| Multiband Dynamics | Multiband Comp |
| Echo | Ribbon |
| Delay | Eddy |
| Reverb, Hybrid Reverb | Vault |
| Saturator | Forge |
| Overdrive, Pedal | Strata |
| Auto Pan, Tremolo | Shiver |

EQ Eight, EQ Three, Compressor, and Glue are reported for manual review in
this implementation. Instruments without a compatible target stay named
placeholders. A native device's settings are not carried to its match, and
the report says so.

## Plug-in devices

Third-party plug-ins resolve against Bloom's installed catalog:

- VST3 by class id. Live stores it as `Uid` `Fields.0`–`Fields.3`, four
  signed 32-bit numbers, each four bytes of the id, most significant first.
  The preset's `ProcessorState` (hex) becomes the insert's state: it is the
  component state that Bloom saves for a VST3. A non-empty
  `ControllerState` (editor-side state) is reported as not imported.
- Audio Units by `ComponentType`/`ComponentSubType`/`ComponentManufacturer`,
  each a four-character code that Live writes as a number. The preset's
  `Buffer` is the unit's ClassInfo property list, which is what Bloom
  stores for an AU.
- Without a saved state, the values in the device's `ParameterList` go into
  the insert's values by `ParameterId`. With a state, the state wins,
  because the list only mirrors it.
- A device's `On` switch becomes the insert's bypass.

A plug-in that isn't installed, a VST2 plug-in and a rack (Live's
`…GroupDevice`) stay as named inserts that load as not installed, with a
report line each. The importer doesn't look inside a rack, so a nested
plug-in's id is never taken for the rack's.

Automation of plug-in parameters isn't imported. Bloom's plug-in lanes name
a parameter by its position, and only the loaded plug-in can turn Live's
`ParameterId` into that position. Each such envelope is counted in the
report.
