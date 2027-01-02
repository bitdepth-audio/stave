# Ableton Live set import

Bloom imports `.als` files saved by Live 10, 11, and 12 through the portable
`projects::als` reader. The reader accepts Live's gzip XML files and raw XML
fixtures. Import creates a new project folder and writes `Import report.txt`;
it does not write into an existing project.

## Current mapping

The first implementation maps arrangement audio and MIDI tracks, group and
return tracks, group parentage, track name/colour/mute/solo, volume and pan,
clip position, MIDI notes, audio clip transpose/detune and static clip gain,
and the first tempo and meter. Audio is copied beside the new session under
`Samples/Imported/`. Audio clip duration and source offset are converted from
beats to seconds at the imported tempo; the song start remains in beats.

The report names material that needs review: missing media, warped clips,
clip fades, later tempo or meter changes, Session View clips, automation,
sends, unsupported devices, and device state that cannot be mapped. Unmapped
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
placeholders. Third-party plug-ins resolve by VST3 class id or AU component
codes when those ids are in Bloom's installed catalog. Plug-in state and
parameter values are not copied yet, so every inserted device is listed in
the report for verification.
