# Ableton Live set import

Bloom imports `.als` files saved by Live 10, 11, and 12 through the portable
`projects::als` reader. The reader accepts Live's gzip XML files and raw XML
fixtures. Import creates a new project folder and writes `Import report.txt`;
it does not write into an existing project.

## Current mapping

The first implementation maps arrangement audio and MIDI tracks, group and
return tracks, group parentage, track name/colour/mute/solo, volume and pan,
clip position, MIDI notes (pitch from each `KeyTrack`), audio clip
transpose/detune, static clip gain and fades, sends to return tracks, track volume
and pan automation, plug-in parameter automation, and the first tempo and meter. Audio is copied beside the new session under
`Samples/Imported/`. Audio clip duration, source offset and fade lengths (`FadeInLength`,
`FadeOutLength`) are converted from beats to seconds at the imported tempo; the song start remains in beats.

The report names material that needs review: missing media, warped clips,
curved clip fades (made straight), later tempo or meter changes, Session View clips, automation
of anything but track volume and pan and plug-in parameters, racks, VST2 plugins, devices with no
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

## Plug-in parameter automation

An envelope whose `PointeeId` is a plug-in parameter's `AutomationTarget`
is kept on that insert by the parameter's `ParameterId`
(`Insert.automation` in the session; Live writes the values normalized
0…1). Bloom's plug-in lanes name a parameter by its position, which only
the loaded plug-in knows. When the plug-in opens, on the UI thread in the
same pass that restores its values, each ID it lists moves onto the track
as that parameter's lane, and the next save stores the lane. An ID the
plug-in doesn't list stays on the insert, through saves, until a version
that lists it loads. The insert's panel says how many lanes wait. For a
plug-in that isn't installed, the report says its envelopes wait for it.
A lane that already has an envelope keeps it. Nothing of this runs on the
audio thread.

DAWproject import takes plug-in automation the same way (by `parameterID`),
and DAWproject export names a loaded plug-in's lanes by the plug-in's own
parameter ID. It also writes envelopes that are still waiting. Automation
of an unloaded plug-in's lane is reported, because Bloom can't name the
parameter.
