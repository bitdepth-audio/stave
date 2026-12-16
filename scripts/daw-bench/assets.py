#!/usr/bin/env python3
"""Generate deterministic identical audio (WAV) and MIDI (SMF + JSON) benchmark assets.

Both Ableton Live 12 and Bloom load these exact same assets across:
  - 5 MIDI channels (polyphonic 4-note chords + 8th-note arpeggio, 8 bars @ 120 BPM)
  - 5 Audio channels (continuous stereo musical harmonic + transient loop, 8 bars @ 120 BPM)
"""

import argparse
import json
import math
import os
import struct
import wave


BPM = 120.0
BARS = 8
BEATS_PER_BAR = 4
TOTAL_BEATS = BARS * BEATS_PER_BAR  # 32 beats = 16.0 seconds at 120 BPM
DURATION_S = TOTAL_BEATS * 60.0 / BPM


def generate_audio_wav(path: str, sample_rate: int = 48000) -> None:
    """Write a 16-second stereo 16-bit PCM WAV with continuous broadband musical content.

    Uses a rich detuned saw/chord progression + gentle percussive transients at -12 dBFS
    so audio effects (Serum 2 FX, etc.) process real non-silent audio continuously
    without ever triggering silence-sleep or denormals.
    """
    num_frames = int(round(DURATION_S * sample_rate))
    # 4-bar chord roots (Hz), repeated twice over 8 bars: C3, A2, F2, G2
    chords = [
        [130.81, 164.81, 196.00, 246.94],  # Cmaj7
        [110.00, 130.81, 164.81, 196.00],  # Am7
        [87.31, 110.00, 130.81, 164.81],   # Fmaj7
        [98.00, 123.47, 146.83, 174.61],   # G7
    ]
    beats_per_chord = 4.0
    frames_per_beat = sample_rate * 60.0 / BPM

    buf = bytearray(num_frames * 4)  # 2 channels * int16
    two_pi = 2.0 * math.pi
    scale = 32767.0 * 0.25  # ~ -12 dBFS peak

    # Pre-build per-beat loop in Python (fast enough for 16s @ 48kHz? 768k frames -> ~0.8s)
    # Use a simple deterministic PRNG for gentle stereo air so spectrum is broadband.
    rng = 0x12345678
    pack_into = struct.pack_into

    for i in range(num_frames):
        beat = i / frames_per_beat
        chord_idx = int(beat // beats_per_chord) % len(chords)
        freqs = chords[chord_idx]
        t = i / sample_rate

        # Additive 3-harmonic saw approximation for each chord voice (stereo detuned)
        l_val = 0.0
        r_val = 0.0
        for f in freqs:
            p1 = two_pi * f * t
            p2 = two_pi * (f * 1.003) * t
            l_val += math.sin(p1) + 0.5 * math.sin(2.0 * p1) + 0.25 * math.sin(3.0 * p1)
            r_val += math.sin(p2) + 0.5 * math.sin(2.0 * p2) + 0.25 * math.sin(3.0 * p2)

        # Gentle 8th-note percussive pulse envelope
        sub = (beat * 2.0) % 1.0
        env = 0.65 + 0.35 * math.exp(-sub * 8.0)

        # Deterministic xorshift noise floor (-36 dB) to prevent any denormals
        rng ^= (rng << 13) & 0xFFFFFFFF
        rng ^= (rng >> 17) & 0xFFFFFFFF
        rng ^= (rng << 5) & 0xFFFFFFFF
        n = ((rng / 4294967295.0) - 0.5) * 0.03

        l_s = max(-1.0, min(1.0, (l_val * 0.14 * env) + n))
        r_s = max(-1.0, min(1.0, (r_val * 0.14 * env) - n))
        pack_into("<hh", buf, i * 4, int(l_s * scale), int(r_s * scale))

    with wave.open(path, "wb") as wf:
        wf.setnchannels(2)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(buf)


def build_midi_notes() -> list[dict]:
    """Build deterministic 8-bar MIDI clip: 4-note chords + 8th-note melody.

    Every note has {pitch, start, duration, velocity} in beats (0..32).
    """
    chords = [
        [48, 52, 55, 59],  # C3 E3 G3 B3
        [45, 48, 52, 55],  # A2 C3 E3 G3
        [41, 45, 48, 52],  # F2 A2 C3 E3
        [43, 47, 50, 53],  # G2 B2 D3 F3
    ]
    arp = [60, 64, 67, 71, 72, 71, 67, 64]
    notes: list[dict] = []

    for bar in range(BARS):
        chord = chords[bar % len(chords)]
        bar_start = float(bar * BEATS_PER_BAR)
        # Re-trigger 4-note chord every 2 beats (held 1.875 beats) for constant polyphony
        for half in (0.0, 2.0):
            for p in chord:
                notes.append({
                    "pitch": p,
                    "start": bar_start + half,
                    "duration": 1.875,
                    "velocity": 96,
                })
        # 8th-note melody on top
        for step in range(8):
            notes.append({
                "pitch": arp[step],
                "start": bar_start + step * 0.5,
                "duration": 0.4,
                "velocity": 100,
            })

    notes.sort(key=lambda n: (n["start"], n["pitch"]))
    return notes


def _varlen(val: int) -> bytes:
    out = [val & 0x7F]
    val >>= 7
    while val:
        out.append((val & 0x7F) | 0x80)
        val >>= 7
    return bytes(reversed(out))


def write_midi_file(path: str, notes: list[dict], ppq: int = 480) -> None:
    """Write Standard MIDI File (Format 0) at 120 BPM."""
    events: list[tuple[int, int, bytes]] = []
    # Tempo meta event: 500,000 us/beat = 120 BPM
    events.append((0, 0, b"\xFF\x51\x03\x07\xA1\x20"))
    for n in notes:
        t_on = int(round(n["start"] * ppq))
        t_off = int(round((n["start"] + n["duration"]) * ppq))
        events.append((t_on, 2, bytes([0x90, n["pitch"] & 0x7F, n["velocity"] & 0x7F])))
        events.append((t_off, 1, bytes([0x80, n["pitch"] & 0x7F, 0])))
    events.append((int(round(TOTAL_BEATS * ppq)), 3, b"\xFF\x2F\x00"))
    events.sort(key=lambda e: (e[0], e[1]))

    track = bytearray()
    last_tick = 0
    for tick, _, msg in events:
        track.extend(_varlen(tick - last_tick))
        track.extend(msg)
        last_tick = tick

    header = struct.pack(">4sIHHH", b"MThd", 6, 0, 1, ppq)
    trk_hdr = struct.pack(">4sI", b"MTrk", len(track))
    with open(path, "wb") as f:
        f.write(header)
        f.write(trk_hdr)
        f.write(track)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out-dir", required=True)
    ap.add_argument("--sample-rate", type=int, default=48000)
    args = ap.parse_args()

    os.makedirs(args.out_dir, exist_ok=True)
    wav_path = os.path.join(args.out_dir, f"bench_audio_{args.sample_rate}.wav")
    mid_path = os.path.join(args.out_dir, "bench_midi.mid")
    json_path = os.path.join(args.out_dir, "bench_midi.json")

    if not os.path.exists(wav_path):
        generate_audio_wav(wav_path, args.sample_rate)
    notes = build_midi_notes()
    write_midi_file(mid_path, notes)
    with open(json_path, "w") as f:
        json.dump({"bpm": BPM, "bars": BARS, "total_beats": TOTAL_BEATS, "notes": notes}, f, indent=2)

    print(json.dumps({
        "wav": wav_path,
        "mid": mid_path,
        "midi_json": json_path,
        "sample_rate": args.sample_rate,
        "duration_s": DURATION_S,
        "note_count": len(notes),
    }))


if __name__ == "__main__":
    main()
