//! Self-describing API reference returned by `GET /api/script`.

use serde_json::{json, Value};

use super::Limits;

pub fn schema_json() -> Value {
    let d = Limits::default();
    json!({
        "language": "JavaScript (ES6+ sandboxed subset)",
        "executionModel": {
            "sandbox": "No filesystem, network, process, FFI, audio-device, or live-recording access.",
            "atomicity": "All DAW mutations run against a staging transaction and commit as one single undo step (\"Run script\"). Any syntax, runtime, DAW validation, or resource-limit error rolls back 100% of changes.",
            "dryRun": "Pass dry_run=true (or ?dry_run=on) to execute the full script, return its result, console logs, and structured mutation list without modifying the session.",
            "defaultLimits": {
                "maxSteps": d.max_steps,
                "maxCallDepth": d.max_call_depth,
                "maxHeapItems": d.max_heap_items,
                "maxStringBytes": d.max_string_bytes,
                "maxMutations": d.max_mutations,
                "maxLogs": d.max_logs,
                "timeoutMs": d.timeout.as_millis() as u64,
            }
        },
        "globals": {
            "daw": "Root Bloom controller object (alias: `bloom`).",
            "music": "Music theory and pitch/gain helpers (C3 = MIDI 60 = middle C).",
            "args": "JSON arguments object supplied by the caller (alias: `params`).",
            "console": "`console.log/info/warn/error(...)` (alias: `print(...)`) captured in `logs`.",
            "range": "`range(end)` or `range(start, end, step)` numeric sequence helper."
        },
        "objects": {
            "daw": [
                "daw.state()",
                "daw.tracks() -> Track[]",
                "daw.track(idOrName) -> Track | null",
                "daw.requireTrack(idOrName) -> Track",
                "daw.selectedTrack() -> Track | null",
                "daw.selectTrack(trackOrIdOrName) -> Track",
                "daw.addTrack(kindOrOpts) -> Track",
                "daw.addAudioTrack(nameOrOpts?) -> Track",
                "daw.addMidiTrack(nameOrOpts?) -> Track",
                "daw.addReturnTrack(nameOrOpts?) -> Track",
                "daw.duplicateTrack(trackOrIdOrName) -> Track",
                "daw.deleteTrack(trackOrIdOrName)",
                "daw.groupTracks(tracks) -> Track (a new group track at the first of them)",
                "daw.ungroupTracks(groups) -> Track[] (the freed children)",
                "daw.clips() -> Clip[]",
                "daw.clip(id) -> Clip | null",
                "daw.moveClips([{ clip, track?, start }])",
                "daw.splitClips(clips, atBeat) -> Clip[]",
                "daw.duplicateClips(clips) -> Clip[]",
                "daw.deleteClips(clips)",
                "daw.crossfade(clips)",
                "daw.plugins(filter?) -> InstalledPlugin[]",
                "daw.findPlugin(idOrName) -> InstalledPlugin | null",
                "daw.meters() -> { main, input, tracks }",
                "daw.setTempo(bpm)",
                "daw.setTimeSignature(num, den)",
                "daw.setLoop(startBeat, lenBeats, enabled?)",
                "daw.locate(beat)",
                "daw.note(beat, length, keyOrNote, velocity?) -> Note",
                "daw.pitch(keyOrNote) -> number"
            ],
            "daw.transport": [
                "bpm / tempo, num, den, grid, metronome, looping, loopStart, loopLen, start, playhead",
                "setTempo(bpm)",
                "setTimeSignature(num, den)",
                "setGrid(grid)",
                "setMetronome(on)",
                "setLoop(start, len, enabled?)",
                "locate(beat)",
                "beatsToSeconds(beats)",
                "secondsToBeats(seconds)",
                "barToBeat(bar)"
            ],
            "daw.main": [
                "volumeDb, pan, limiter, ceilingDb, strip",
                "setVolume(db)",
                "setPan(pan)",
                "setLimiter(on, ceilingDb?)",
                "setStrip({ eq?, bands?, comp?, threshold?, ratio?, attackMs?, releaseMs? })"
            ],
            "Track": [
                "id, kind, name, volumeDb, pan, mute, solo, arm, monitor, color, pre, print, frozen, isGroup, folded, group (its parent group Track | null)",
                "rename(name)",
                "setVolume(db) / setPan(pan) / setMute(on) / setSolo(on) / setArm(on) / setMonitor(mode) / setColor(idx) / setPre(on) / setPrint(on)",
                "setMixer({ volumeDb?, pan?, mute?, solo?, arm?, monitor?, color?, pre?, print? })",
                "sends() / setSend(returnTrackOrId, db) / clearSend(returnTrackOrId)",
                "strip() / setStrip({ eq?, bands?, comp?, threshold?, ratio?, attackMs?, releaseMs? })",
                "clips() -> Clip[]",
                "addMidiClip(start, length, notes?, name?) | addMidiClip({ start, length, notes?, expression?, name? }) -> Clip",
                "plugins() -> PluginInsert[] / addPlugin(idOrName) -> PluginInsert",
                "automation(param?) / automate(param, points) / clearAutomation(param)",
                "select() / duplicate() -> Track / delete()",
                "children() -> Track[] (a group's direct children) / setFolded(on)"
            ],
            "Clip": [
                "id, trackId, track, name, kind, isMidi, isAudio, file, start, end, span, offset, length, fadeIn, fadeOut, transpose, detune",
                "rename(name)",
                "moveTo(startBeat, targetTrack?)",
                "trim({ start?, offset?, length? }) | trim(start, offset, length)",
                "setFades(fadeIn, fadeOut)",
                "setPitch(transposeSemitones, detuneCents?)",
                "split(atBeat) -> Clip[] / duplicate() -> Clip / delete()",
                "notes() / setNotes(notes) / addNote(beat, len, keyOrNote, vel?) / addNotes(notes) / clearNotes()",
                "transposeNotes(semitones) / quantizeNotes(gridBeats, strength?)",
                "expression() / setExpression(events) / addCc(beat, cc, val) / addPitchBend(beat, val) / addSustain(beat, on)"
            ],
            "PluginInsert": [
                "uid, id, name, vendor, trackId, track, bypass, stereoOutputs",
                "setBypass(on) / toggleBypass()",
                "params() / presets()",
                "setParam(indexOrName, normalizedValue)",
                "setPreset(indexOrName)",
                "automate(indexOrName, points)",
                "remove()"
            ],
            "music": [
                "music.noteToMidi(\"C3\") -> 60",
                "music.midiToNote(60) -> \"C3\"",
                "music.scale(root, kind?, octaves?) -> number[]",
                "music.chord(root, quality?, inversion?) -> number[]",
                "music.transpose(noteOrKey, semitones)",
                "music.dbToGain(db) / music.gainToDb(gain)"
            ]
        },
        "example": "daw.setTempo(124);\nconst bass = daw.addMidiTrack({ name: 'Bass', volumeDb: -4 });\nconst notes = [0, 1, 2, 3].map(i => daw.note(i, 0.75, music.scale('C2', 'minor')[i * 2], 0.85));\nconst clip = bass.addMidiClip(0, 4, notes, 'Riff');\nreturn { track: bass.id, clip: clip.id, notes: clip.notes().length };"
    })
}
