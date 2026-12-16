#!/usr/bin/env python3
"""Generate identical Ableton Live 12 (.als) benchmark projects from a Live 12 template.

Supports three scenes:
  - midi5:      5 independent MIDI channels with identical MIDI clip + MIDI plugin (e.g. Serum 2 VST3)
  - audio5:     5 independent Audio channels with identical WAV clip + Audio plugin (e.g. Serum 2 FX VST3)
  - combined10: 5 MIDI channels + 5 Audio channels (10 independent channels, 10 plugins)
"""

import argparse
import copy
import gzip
import json
import os
import struct
import wave
import xml.etree.ElementTree as ET

import live_transport


# An Ableton Live set to take track and device templates from.
TEMPLATE_ALS = os.environ["DAW_BENCH_TEMPLATE_ALS"]

# Default VST3 plugins (from Ableton PluginScanDb.txt / moduleinfo.json)
DEFAULT_MIDI_PLUGIN = ("Serum 2", "56534558667350736572756d20320000")
DEFAULT_AUDIO_PLUGIN = ("Serum 2 FX", "56534558667351736572756d20322066")


def uid_hex_to_fields(uid_hex: str) -> tuple[int, int, int, int]:
    clean = uid_hex.replace("-", "")
    if len(clean) != 32:
        raise ValueError(f"Expected 32 hex chars for VST3 UID, got {uid_hex!r}")
    return struct.unpack(">iiii", bytes.fromhex(clean))


class IdAlloc:
    def __init__(self, start: int = 50000):
        self.next_id = start

    def take(self) -> str:
        v = self.next_id
        self.next_id += 1
        return str(v)


def renumber_ids(elem: ET.Element, alloc: IdAlloc) -> None:
    """Assign fresh unique IDs to all Pointee/Target nodes so Ableton never sees duplicate PointeeIds."""
    for node in elem.iter():
        if "Id" in node.attrib and (
            node.tag == "Pointee"
            or node.tag.endswith("Target")
            or node.tag.startswith("ControllerTargets.")
        ):
            node.set("Id", alloc.take())


def build_vst3_device(template_pd: ET.Element, name: str, uid_hex: str, device_type: int, alloc: IdAlloc) -> ET.Element:
    """Clone a PluginDevice from the template and retarget it to a VST3 plugin with default init state."""
    pd = copy.deepcopy(template_pd)
    pd.set("Id", "0")
    renumber_ids(pd, alloc)

    # Clear SourceContext / preset metadata
    sc = pd.find("SourceContext/Value/BranchSourceContext/BrowserContentPath")
    if sc is not None:
        sc.set("Value", "")
    un = pd.find("UserName")
    if un is not None:
        un.set("Value", "")

    # Clear parameter list so Ableton populates defaults from the plugin
    pl = pd.find("ParameterList")
    if pl is not None:
        pl.clear()

    fields = uid_hex_to_fields(uid_hex)
    v3 = pd.find(".//Vst3PluginInfo")
    if v3 is None:
        raise RuntimeError("Template PluginDevice missing Vst3PluginInfo")

    # Set Name, Uid, DeviceType (1=Instrument, 2=AudioFx), and clear ProcessorState
    # so the plugin loads its exact default init patch identically to Bloom.
    v3.find("Name").set("Value", name)
    v3.find("DeviceType").set("Value", str(device_type))
    if device_type == 1:
        v3.find("NumAudioInputs").set("Value", "0")
        v3.find("NumAudioOutputs").set("Value", "1")
    else:
        v3.find("NumAudioInputs").set("Value", "1")
        v3.find("NumAudioOutputs").set("Value", "1")

    for uid_el in v3.findall(".//Uid"):
        for idx, val in enumerate(fields):
            f_el = uid_el.find(f"Fields.{idx}")
            if f_el is not None:
                f_el.set("Value", str(val))

    preset = v3.find("Preset/Vst3Preset")
    if preset is not None:
        dt = preset.find("DeviceType")
        if dt is not None:
            dt.set("Value", str(device_type))
        ps = preset.find("ProcessorState")
        if ps is not None:
            ps.text = ""
        cs = preset.find("ControllerState")
        if cs is not None:
            cs.text = ""
        # Remove stored parameters
        param_settings = preset.find("ParameterSettings")
        if param_settings is not None:
            param_settings.clear()

    return pd


def route_to_main(tr: ET.Element) -> None:
    """Route track directly to Main/Master output (not a deleted GroupTrack)."""
    ao = tr.find("DeviceChain/AudioOutputRouting")
    if ao is not None:
        t = ao.find("Target")
        if t is not None:
            t.set("Value", "AudioOut/Main")
        u = ao.find("UpperDisplayString")
        if u is not None:
            u.set("Value", "Main")
        l = ao.find("LowerDisplayString")
        if l is not None:
            l.set("Value", "")


def build_midi_track(
    template_track: ET.Element,
    template_pd: ET.Element,
    track_id: int,
    name: str,
    midi_notes: list[dict],
    total_beats: float,
    plugin_name: str,
    plugin_uid: str,
    alloc: IdAlloc,
) -> ET.Element:
    tr = copy.deepcopy(template_track)
    tr.set("Id", str(track_id))
    renumber_ids(tr, alloc)

    tg = tr.find("TrackGroupId")
    if tg is not None:
        tg.set("Value", "-1")
    route_to_main(tr)

    for tag in ("EffectiveName", "UserName", "MemorizedFirstClipName"):
        el = tr.find(f"Name/{tag}")
        if el is not None:
            el.set("Value", name)

    # Ensure unmuted, 0 dB volume, centered pan, not armed, not frozen
    mixer = tr.find("DeviceChain/Mixer")
    if mixer is not None:
        on_man = mixer.find("Speaker/Manual")
        if on_man is not None:
            on_man.set("Value", "true")
        vol_man = mixer.find("Volume/Manual")
        if vol_man is not None:
            vol_man.set("Value", "1")
        pan_man = mixer.find("Pan/Manual")
        if pan_man is not None:
            pan_man.set("Value", "0")
        for send in mixer.findall("Sends/TrackSendHolder/Send/Manual"):
            send.set("Value", "0.0003162277571")  # -inf dB
    arm = tr.find("DeviceChain/MainSequencer/Recorder/IsArmed")
    if arm is not None:
        arm.set("Value", "false")
    freeze = tr.find("Freeze")
    if freeze is not None:
        freeze.set("Value", "false")

    # Replace devices with just our MIDI instrument plugin
    devices = tr.find("DeviceChain/DeviceChain/Devices")
    if devices is None:
        raise RuntimeError("Template MidiTrack missing Devices")
    devices.clear()
    devices.append(build_vst3_device(template_pd, plugin_name, plugin_uid, device_type=1, alloc=alloc))

    # Clear session clips and take lanes
    for slot in tr.findall(".//ClipSlotList/ClipSlot/ClipSlot/Value"):
        slot.clear()
    tl = tr.find("TakeLanes/TakeLanes")
    if tl is not None:
        tl.clear()

    # Build single arrangement MidiClip spanning 0..total_beats
    events = tr.find("DeviceChain/MainSequencer/ClipTimeable/ArrangerAutomation/Events")
    if events is None:
        raise RuntimeError("Template MidiTrack missing ArrangerAutomation/Events")
    template_clip = events.find("MidiClip")
    if template_clip is None:
        # Try finding any MidiClip in the track
        template_clip = tr.find(".//MidiClip")
    if template_clip is None:
        raise RuntimeError("Template MidiTrack has no MidiClip to clone")
    clip = copy.deepcopy(template_clip)
    events.clear()

    clip.set("Id", "0")
    clip.set("Time", "0")
    clip.find("CurrentStart").set("Value", "0")
    clip.find("CurrentEnd").set("Value", str(total_beats))
    loop = clip.find("Loop")
    if loop is not None:
        loop.find("LoopStart").set("Value", "0")
        loop.find("LoopEnd").set("Value", str(total_beats))
        loop.find("LoopOn").set("Value", "true")
        loop.find("OutMarker").set("Value", str(total_beats))
        sr = loop.find("StartRelative")
        if sr is not None:
            sr.set("Value", "0")
    cn = clip.find("Name")
    if cn is not None:
        cn.set("Value", f"{name} Clip")
    dis = clip.find("Disabled")
    if dis is not None:
        dis.set("Value", "false")

    # Populate KeyTracks from midi_notes
    by_pitch: dict[int, list[dict]] = {}
    for n in midi_notes:
        by_pitch.setdefault(int(n["pitch"]), []).append(n)

    notes_el = clip.find("Notes")
    kt_container = notes_el.find("KeyTracks")
    kt_container.clear()
    note_id = 1
    for kt_idx, pitch in enumerate(sorted(by_pitch.keys())):
        kt = ET.SubElement(kt_container, "KeyTrack", {"Id": str(kt_idx)})
        kn = ET.SubElement(kt, "Notes")
        for n in by_pitch[pitch]:
            ET.SubElement(kn, "MidiNoteEvent", {
                "Time": f"{n['start']:.6f}",
                "Duration": f"{n['duration']:.6f}",
                "Velocity": str(n["velocity"]),
                "OffVelocity": "64",
                "Probability": "1",
                "VelocityDeviation": "0",
                "IsEnabled": "true",
                "NoteId": str(note_id),
            })
            note_id += 1
        ET.SubElement(kt, "MidiKey", {"Value": str(pitch)})
    nid_gen = notes_el.find("NoteIdGenerator/NextId")
    if nid_gen is not None:
        nid_gen.set("Value", str(note_id))

    events.append(clip)
    return tr


def build_audio_track(
    template_track: ET.Element,
    template_pd: ET.Element,
    track_id: int,
    name: str,
    wav_path: str,
    total_beats: float,
    plugin_name: str,
    plugin_uid: str,
    alloc: IdAlloc,
) -> ET.Element:
    tr = copy.deepcopy(template_track)
    tr.set("Id", str(track_id))
    renumber_ids(tr, alloc)

    tg = tr.find("TrackGroupId")
    if tg is not None:
        tg.set("Value", "-1")
    route_to_main(tr)

    for tag in ("EffectiveName", "UserName", "MemorizedFirstClipName"):
        el = tr.find(f"Name/{tag}")
        if el is not None:
            el.set("Value", name)

    mixer = tr.find("DeviceChain/Mixer")
    if mixer is not None:
        on_man = mixer.find("Speaker/Manual")
        if on_man is not None:
            on_man.set("Value", "true")
        vol_man = mixer.find("Volume/Manual")
        if vol_man is not None:
            vol_man.set("Value", "1")
        pan_man = mixer.find("Pan/Manual")
        if pan_man is not None:
            pan_man.set("Value", "0")
        for send in mixer.findall("Sends/TrackSendHolder/Send/Manual"):
            send.set("Value", "0.0003162277571")
    arm = tr.find("DeviceChain/MainSequencer/Recorder/IsArmed")
    if arm is not None:
        arm.set("Value", "false")
    freeze = tr.find("Freeze")
    if freeze is not None:
        freeze.set("Value", "false")

    devices = tr.find("DeviceChain/DeviceChain/Devices")
    if devices is None:
        raise RuntimeError("Template AudioTrack missing Devices")
    devices.clear()
    devices.append(build_vst3_device(template_pd, plugin_name, plugin_uid, device_type=2, alloc=alloc))

    # Clear session clips and take lanes
    for slot in tr.findall(".//ClipSlotList/ClipSlot/ClipSlot/Value"):
        slot.clear()
    tl = tr.find("TakeLanes/TakeLanes")
    if tl is not None:
        tl.clear()

    # Inspect WAV metadata
    abs_wav = os.path.abspath(wav_path)
    with wave.open(abs_wav, "rb") as wf:
        num_frames = wf.getnframes()
        sample_rate = wf.getframerate()
    file_size = os.path.getsize(abs_wav)

    events = tr.find("DeviceChain/MainSequencer/Sample/ArrangerAutomation/Events")
    if events is None:
        raise RuntimeError("Template AudioTrack missing ArrangerAutomation/Events")
    template_clip = events.find("AudioClip")
    if template_clip is None:
        template_clip = tr.find(".//AudioClip")
    if template_clip is None:
        raise RuntimeError("Template AudioTrack has no AudioClip to clone")
    clip = copy.deepcopy(template_clip)
    events.clear()

    clip.set("Id", "0")
    clip.set("Time", "0")
    clip.find("CurrentStart").set("Value", "0")
    clip.find("CurrentEnd").set("Value", str(total_beats))
    loop = clip.find("Loop")
    if loop is not None:
        loop.find("LoopStart").set("Value", "0")
        loop.find("LoopEnd").set("Value", str(total_beats))
        loop.find("LoopOn").set("Value", "true")
        loop.find("OutMarker").set("Value", str(total_beats))
        sr = loop.find("StartRelative")
        if sr is not None:
            sr.set("Value", "0")
        hls = loop.find("HiddenLoopStart")
        if hls is not None:
            hls.set("Value", "0")
        hle = loop.find("HiddenLoopEnd")
        if hle is not None:
            hle.set("Value", str(total_beats))
    wm = clip.find("WarpMarkers")
    if wm is not None:
        wm.clear()
        ET.SubElement(wm, "WarpMarker", {"Id": "0", "SecTime": "0", "BeatTime": "0"})
        ET.SubElement(wm, "WarpMarker", {"Id": "1", "SecTime": f"{num_frames / sample_rate:.6f}", "BeatTime": f"{total_beats:.6f}"})
    cn = clip.find("Name")
    if cn is not None:
        cn.set("Value", f"{name} Clip")
    dis = clip.find("Disabled")
    if dis is not None:
        dis.set("Value", "false")
    # Disable Warp so Ableton does raw PCM playback identical to Bloom
    iw = clip.find("IsWarped")
    if iw is not None:
        iw.set("Value", "false")
    vol = clip.find("SampleVolume")
    if vol is not None:
        vol.set("Value", "1")
    pc = clip.find("PitchCoarse")
    if pc is not None:
        pc.set("Value", "0")
    pf = clip.find("PitchFine")
    if pf is not None:
        pf.set("Value", "0")

    sref = clip.find("SampleRef")
    if sref is not None:
        fref = sref.find("FileRef")
        if fref is not None:
            fref.find("RelativePathType").set("Value", "1")
            fref.find("RelativePath").set("Value", "")
            fref.find("Path").set("Value", abs_wav)
            ofs = fref.find("OriginalFileSize")
            if ofs is not None:
                ofs.set("Value", str(file_size))
            # The template's checksum is another file's: 0 is "not known", so Live does not take the
            # file for a changed one and amend the set (which makes quitting ask to save).
            crc = fref.find("OriginalCrc")
            if crc is not None:
                crc.set("Value", "0")
        lmd = sref.find("LastModDate")
        if lmd is not None:
            lmd.set("Value", str(int(os.path.getmtime(abs_wav))))
        dd = sref.find("DefaultDuration")
        if dd is not None:
            dd.set("Value", str(num_frames))
        dsr = sref.find("DefaultSampleRate")
        if dsr is not None:
            dsr.set("Value", str(sample_rate))

    events.append(clip)
    return tr


def generate_als(
    out_path: str,
    scene: str,
    wav_path: str,
    midi_json_path: str,
    midi_plugin_name: str,
    midi_plugin_uid: str,
    audio_plugin_name: str,
    audio_plugin_uid: str,
    midi_tracks_n: int = 5,
    audio_tracks_n: int = 5,
) -> None:
    with open(midi_json_path) as f:
        midi_data = json.load(f)
    midi_notes = midi_data["notes"]
    total_beats = float(midi_data["total_beats"])
    bpm = float(midi_data["bpm"])

    with gzip.open(TEMPLATE_ALS, "rb") as f:
        tree = ET.parse(f)
    root = tree.getroot()
    ls = root.find("LiveSet")
    tracks_el = ls.find("Tracks")

    # Find template MidiTrack (with MidiClip), AudioTrack (with AudioClip), ReturnTracks, PluginDevice (Vst3)
    tmpl_midi = None
    tmpl_audio = None
    tmpl_returns = []
    tmpl_pd = None
    for t in tracks_el:
        if t.tag == "MidiTrack" and tmpl_midi is None and t.find(".//MidiClip") is not None:
            tmpl_midi = copy.deepcopy(t)
        if t.tag == "AudioTrack" and tmpl_audio is None and t.find(".//AudioClip") is not None:
            tmpl_audio = copy.deepcopy(t)
        if t.tag == "ReturnTrack":
            rt = copy.deepcopy(t)
            rdevs = rt.find("DeviceChain/DeviceChain/Devices")
            if rdevs is not None:
                rdevs.clear()
            tmpl_returns.append(rt)
        if tmpl_pd is None:
            for pd in t.iter("PluginDevice"):
                if pd.find(".//Vst3PluginInfo") is not None:
                    tmpl_pd = copy.deepcopy(pd)
                    break

    if tmpl_midi is None or tmpl_audio is None or tmpl_pd is None:
        raise RuntimeError(f"Could not find required templates in {TEMPLATE_ALS}")

    # Clear tracks and rebuild cleanly (keep empty ReturnTracks so TrackSendHolders stay valid)
    tracks_el.clear()
    alloc = IdAlloc(60000)
    next_track_id = 100

    n_midi = midi_tracks_n if scene in ("midi5", "combined10") else 0
    n_audio = audio_tracks_n if scene in ("audio5", "combined10") else 0

    for i in range(n_midi):
        tracks_el.append(
            build_midi_track(
                tmpl_midi, tmpl_pd, next_track_id, f"MIDI {i+1}",
                midi_notes, total_beats, midi_plugin_name, midi_plugin_uid, alloc
            )
        )
        next_track_id += 1

    for i in range(n_audio):
        tracks_el.append(
            build_audio_track(
                tmpl_audio, tmpl_pd, next_track_id, f"Audio {i+1}",
                wav_path, total_beats, audio_plugin_name, audio_plugin_uid, alloc
            )
        )
        next_track_id += 1

    for rt in tmpl_returns:
        tracks_el.append(rt)

    # Master track: only the bench's transport device (see live_transport), Tempo = 120 BPM
    master = ls.find("MainTrack")
    if master is None:
        master = ls.find("MasterTrack")
    if master is not None:
        mdevs = master.find("DeviceChain/DeviceChain/Devices")
        if mdevs is None:
            raise RuntimeError("Template main track has no device chain for the transport device")
        mdevs.clear()
        amxd_path = os.path.join(os.path.dirname(os.path.abspath(out_path)), "Bench Transport.amxd")
        data = live_transport.amxd()
        with open(amxd_path, "wb") as f:
            f.write(data)
        dev = live_transport.device_xml(amxd_path, len(data))
        renumber_ids(dev, alloc)
        mdevs.append(dev)
        tempo_man = master.find("DeviceChain/Mixer/Tempo/Manual")
        if tempo_man is not None:
            tempo_man.set("Value", str(bpm))
        vol_man = master.find("DeviceChain/Mixer/Volume/Manual")
        if vol_man is not None:
            vol_man.set("Value", "1")

    # Reset Arrangement scroll/zoom to bars 1..9 (beats 0..total_beats) so clips are immediately visible
    for stp in ls.findall("ScrollerTimePreserver"):
        lt = stp.find("LeftTime")
        rt = stp.find("RightTime")
        if lt is not None:
            lt.set("Value", "0")
        if rt is not None:
            rt.set("Value", str(total_beats))
    ts_el = ls.find("TimeSelection")
    if ts_el is not None:
        for tag in ("AnchorTime", "OtherTime"):
            el = ts_el.find(tag)
            if el is not None:
                el.set("Value", "0")

    # Configure Transport: Loop ON from 0..total_beats, playhead at 0
    tr = ls.find("Transport")
    if tr is not None:
        tr.find("LoopOn").set("Value", "true")
        tr.find("LoopStart").set("Value", "0")
        tr.find("LoopLength").set("Value", str(total_beats))
        tr.find("CurrentTime").set("Value", "0")

    # Ensure NextPointeeId is above all allocated IDs
    npid = ls.find("NextPointeeId")
    if npid is not None:
        npid.set("Value", str(alloc.next_id + 1000))

    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    xml_bytes = ET.tostring(root, encoding="utf-8", xml_declaration=True)
    with gzip.open(out_path, "wb") as f:
        f.write(xml_bytes)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True)
    ap.add_argument("--scene", choices=["midi5", "audio5", "combined10"], required=True)
    ap.add_argument("--wav", required=True)
    ap.add_argument("--midi-json", required=True)
    ap.add_argument("--midi-plugin-name", default=DEFAULT_MIDI_PLUGIN[0])
    ap.add_argument("--midi-plugin-uid", default=DEFAULT_MIDI_PLUGIN[1])
    ap.add_argument("--audio-plugin-name", default=DEFAULT_AUDIO_PLUGIN[0])
    ap.add_argument("--audio-plugin-uid", default=DEFAULT_AUDIO_PLUGIN[1])
    ap.add_argument("--midi-tracks", type=int, default=5)
    ap.add_argument("--audio-tracks", type=int, default=5)
    args = ap.parse_args()

    generate_als(
        args.out,
        args.scene,
        args.wav,
        args.midi_json,
        args.midi_plugin_name,
        args.midi_plugin_uid,
        args.audio_plugin_name,
        args.audio_plugin_uid,
        args.midi_tracks,
        args.audio_tracks,
    )
    print(f"Generated {args.out}")


if __name__ == "__main__":
    main()
