"""replica-synth: synthetic capture folders from known systems, in the
capture format (capture.json + input.wav + output.wav, or ir.wav), for
developing and testing the trainer and the plugin before real captures
exist.

    replica-synth <dir> --system tanh-amp|diode|compressor|cab-ir|room-ir

Device systems:

* tanh-amp    input high-pass, x10 gain into an asymmetric tanh stage,
              a tone stack (low shelf, mid scoop, presence), a second
              softer stage, a 6 kHz output low-pass.
* diode       an asymmetric diode clipper: an RC low-pass into an
              exponential-diode soft clip, then a 5 kHz low-pass.
* compressor  a soft-knee feed-forward RMS compressor (−24 dBFS, 4:1,
              5/80 ms) with makeup into gentle tube-like saturation.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import numpy as np
from scipy.signal import lfilter

from . import wav

RATE = 48_000
SEND_DBFS = -12.0


# ------------------------------------------------------------------ filters


def biquad(kind: str, f0: float, q: float = 0.707, gain_db: float = 0.0, fs: int = RATE):
    """RBJ cookbook (b, a)."""
    a_ = 10 ** (gain_db / 40)
    w = 2 * np.pi * f0 / fs
    cw, sw = np.cos(w), np.sin(w)
    al = sw / (2 * q)
    if kind == "lowpass":
        b = [(1 - cw) / 2, 1 - cw, (1 - cw) / 2]
        a = [1 + al, -2 * cw, 1 - al]
    elif kind == "highpass":
        b = [(1 + cw) / 2, -(1 + cw), (1 + cw) / 2]
        a = [1 + al, -2 * cw, 1 - al]
    elif kind == "peak":
        b = [1 + al * a_, -2 * cw, 1 - al * a_]
        a = [1 + al / a_, -2 * cw, 1 - al / a_]
    elif kind == "lowshelf":
        s = 2 * np.sqrt(a_) * al
        b = [a_ * ((a_ + 1) - (a_ - 1) * cw + s), 2 * a_ * ((a_ - 1) - (a_ + 1) * cw), a_ * ((a_ + 1) - (a_ - 1) * cw - s)]
        a = [(a_ + 1) + (a_ - 1) * cw + s, -2 * ((a_ - 1) + (a_ + 1) * cw), (a_ + 1) + (a_ - 1) * cw - s]
    elif kind == "highshelf":
        s = 2 * np.sqrt(a_) * al
        b = [a_ * ((a_ + 1) + (a_ - 1) * cw + s), -2 * a_ * ((a_ - 1) + (a_ + 1) * cw), a_ * ((a_ + 1) + (a_ - 1) * cw - s)]
        a = [(a_ + 1) - (a_ - 1) * cw + s, 2 * ((a_ - 1) - (a_ + 1) * cw), (a_ + 1) - (a_ - 1) * cw - s]
    else:
        raise ValueError(kind)
    b, a = np.array(b), np.array(a)
    return b / a[0], a / a[0]


def filt(x, kind, f0, q=0.707, gain_db=0.0):
    b, a = biquad(kind, f0, q, gain_db)
    return lfilter(b, a, x)


def one_pole(x, fc):
    p = np.exp(-2 * np.pi * fc / RATE)
    return lfilter([1 - p], [1, -p], x)


# ------------------------------------------------------------------ systems


def tanh_amp(x):
    x = filt(x, "highpass", 80.0)
    bias = 0.3
    v = np.tanh(10.0 * x + bias) - np.tanh(bias)
    v = filt(v, "lowshelf", 200.0, 0.7, -3.0)
    v = filt(v, "peak", 550.0, 0.8, -6.0)
    v = filt(v, "highshelf", 3000.0, 0.7, 4.0)
    v = np.tanh(1.8 * v) / 1.8
    v = filt(v, "lowpass", 6000.0, 0.6)
    return 0.6 * v


def diode(x):
    v = one_pole(x, 8000.0) * 6.0
    # Exponential diode pair, the negative one with a higher knee.
    pos = 1.0 - np.exp(-np.maximum(v, 0.0))
    neg = -0.6 * (1.0 - np.exp(np.minimum(v, 0.0) / 0.6))
    return one_pole(pos + neg, 5000.0) * 0.8


def compressor(x):
    thr, ratio, knee, makeup = -24.0, 4.0, 6.0, 8.0
    att, rel = np.exp(-1 / (0.005 * RATE)), np.exp(-1 / (0.080 * RATE))
    sq = np.asarray(x, np.float64) ** 2
    env = 0.0
    gain = np.empty_like(sq)
    for n, s in enumerate(sq):
        c = att if s > env else rel
        env = c * env + (1 - c) * s
        lvl = 10 * np.log10(env + 1e-12)
        over = lvl - thr
        if over <= -knee / 2:
            gr = 0.0
        elif over >= knee / 2:
            gr = over * (1 - 1 / ratio)
        else:
            gr = (1 - 1 / ratio) * (over + knee / 2) ** 2 / (2 * knee)
        gain[n] = 10 ** ((makeup - gr) / 20)
    v = x * gain
    # Tube-like warmth: a little even-order bend.
    return np.tanh(1.2 * v + 0.1 * v * v) / 1.2


SYSTEMS = {"tanh-amp": tanh_amp, "diode": diode, "compressor": compressor}


# ------------------------------------------------------------------ signal


def _pluck(rng, freq, seconds, decay):
    """Karplus-Strong string."""
    n = int(seconds * RATE)
    period = max(2, int(RATE / freq))
    excite = np.zeros(n)
    excite[:period] = rng.uniform(-1, 1, period)
    # y[n] = x[n] + decay·(y[n−P] + y[n−P−1])/2
    a = np.zeros(period + 2)
    a[0], a[period], a[period + 1] = 1.0, -decay / 2, -decay / 2
    return lfilter([1.0], a, excite)


def _sweep(seconds, lo=20.0, hi=20000.0):
    t = np.arange(int(seconds * RATE)) / RATE
    k = np.log(hi / lo)
    return np.sin(2 * np.pi * lo * seconds / k * (np.exp(t / seconds * k) - 1))


def program(rng, seconds: float) -> np.ndarray:
    """Guitar-like material: plucked notes and chords at varied dynamics,
    sweeps and noise bursts at several levels."""
    out = []
    total = 0
    notes = 82.4 * 2 ** (np.arange(0, 30) / 12)
    while total < seconds * RATE:
        r = rng.random()
        if r < 0.55:
            dur = rng.uniform(0.4, 1.6)
            chord = rng.choice(notes, size=rng.integers(1, 5), replace=False)
            seg = sum(_pluck(rng, f, dur, rng.uniform(0.985, 0.998)) for f in chord) / np.sqrt(len(chord))
            seg *= 10 ** (rng.uniform(-24, 0) / 20)
        elif r < 0.75:
            seg = _sweep(rng.uniform(1.0, 3.0)) * 10 ** (rng.uniform(-30, -2) / 20)
        elif r < 0.92:
            n = int(rng.uniform(0.2, 1.0) * RATE)
            seg = np.cumsum(rng.standard_normal(n)) * 0.02
            seg = rng.standard_normal(n) * 0.5 + (seg - seg.mean()) * 0.2
            seg = filt(seg, "lowpass", rng.uniform(800, 12000))
            seg *= 10 ** (rng.uniform(-36, -3) / 20) / (np.max(np.abs(seg)) + 1e-9)
        else:
            seg = np.zeros(int(rng.uniform(0.05, 0.3) * RATE))
        fade = min(256, len(seg) // 2)
        if fade:
            seg[:fade] *= np.linspace(0, 1, fade)
            seg[-fade:] *= np.linspace(1, 0, fade)
        out.append(seg)
        total += len(seg)
    x = np.concatenate(out)[: int(seconds * RATE)]
    return 0.9 * x / np.max(np.abs(x))


# ------------------------------------------------------------------ writers


def device_capture(out: Path, system: str, train_s: float, val_s: float, seed: int) -> None:
    fn = SYSTEMS[system]
    rng = np.random.default_rng(seed)
    cal = 10 ** (SEND_DBFS / 20) * np.sin(2 * np.pi * 1000 * np.arange(RATE) / RATE)
    gap = np.zeros(RATE // 4)
    train = program(rng, train_s)
    val = program(np.random.default_rng(seed + 1000), val_s)
    x = np.concatenate([cal, gap, train, gap, val]).astype(np.float32)
    y = fn(x.astype(np.float64)).astype(np.float32)
    starts = np.cumsum([0, len(cal), len(gap), len(train), len(gap)])
    segments = [
        {"name": "calibration", "start": int(starts[0]), "len": len(cal), "role": "calibration"},
        {"name": "program", "start": int(starts[2]), "len": len(train), "role": "train"},
        {"name": "program-heldout", "start": int(starts[4]), "len": len(val), "role": "validation"},
    ]
    out.mkdir(parents=True, exist_ok=True)
    wav.write(out / "input.wav", RATE, x)
    wav.write(out / "output.wav", RATE, y)
    meta = {
        "version": 1, "kind": "device", "sample_rate": RATE, "device": f"Synthetic {system}",
        "signal": "bitdepth-capture-v1", "send_level_dbfs": SEND_DBFS, "round_trip_frames": 0,
        "channels": {"in": 1, "out": 1}, "segments": segments,
        "quality": {"noise_floor_dbfs": -144.0, "repeat_esr": 0.0, "clipped": bool(np.max(np.abs(y)) >= 1.0), "drift_ppm": 0.0},
    }
    (out / "capture.json").write_text(json.dumps(meta, indent=2))


def cab_ir(rng) -> np.ndarray:
    """A 4x12-ish cabinet: resonant low end, presence peak, steep top cut."""
    n = 4096
    h = np.zeros(n)
    h[0] = 1.0
    h = filt(h, "highpass", 75.0, 1.1)
    h = filt(h, "peak", 120.0, 1.5, 4.0)
    h = filt(h, "peak", 2400.0, 1.2, 5.0)
    h = filt(h, "peak", 900.0, 1.0, -3.0)
    for _ in range(3):
        h = filt(h, "lowpass", 5200.0, 0.8)
    h += 0.08 * np.convolve(h, rng.standard_normal(64) * np.exp(-np.arange(64) / 12.0))[:n]
    h *= np.exp(-np.arange(n) / 900.0)
    return (h / np.max(np.abs(h)) * 0.9)[:, None]


def room_ir(rng, seconds=2.5) -> np.ndarray:
    """A stereo hall: early reflections, then decorrelated decaying noise
    darkening as it decays."""
    n = int(seconds * RATE)
    t = np.arange(n) / RATE
    chans = []
    for c in range(2):
        noise = rng.standard_normal(n) * np.exp(-6.9 * t / (seconds * 0.8))
        bright = filt(noise, "lowpass", 9000.0)
        dark = filt(noise, "lowpass", 1800.0)
        mix = np.clip(t / seconds * 1.6, 0, 1)
        h = (1 - mix) * bright + mix * dark
        h[: int(0.008 * RATE)] = 0.0
        h[0] = 1.0
        for k in range(8):
            d = int(rng.uniform(0.004, 0.04) * RATE)
            h[d] += rng.uniform(0.2, 0.5) * (-1) ** k
        chans.append(h)
    h = np.stack(chans, axis=1)
    return h / np.max(np.abs(h)) * 0.7


def ir_capture(out: Path, system: str, seed: int) -> None:
    rng = np.random.default_rng(seed)
    h = cab_ir(rng) if system == "cab-ir" else room_ir(rng)
    out.mkdir(parents=True, exist_ok=True)
    wav.write(out / "ir.wav", RATE, h.astype(np.float32))
    meta = {
        "version": 1, "kind": "ir", "sample_rate": RATE, "device": f"Synthetic {system}",
        "signal": "ess-v1", "send_level_dbfs": SEND_DBFS, "round_trip_frames": 0,
        "channels": {"in": 1, "out": int(h.shape[1])},
        "segments": [{"name": "ir", "start": 0, "len": int(h.shape[0]), "role": "train"}],
        "quality": {"noise_floor_dbfs": -144.0, "repeat_esr": 0.0, "clipped": False, "drift_ppm": 0.0},
    }
    (out / "capture.json").write_text(json.dumps(meta, indent=2))


def main(argv=None) -> int:
    p = argparse.ArgumentParser(prog="replica-synth", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("out", type=Path)
    p.add_argument("--system", required=True, choices=[*SYSTEMS, "cab-ir", "room-ir"])
    p.add_argument("--train-seconds", type=float, default=60.0)
    p.add_argument("--validation-seconds", type=float, default=10.0)
    p.add_argument("--seed", type=int, default=1)
    a = p.parse_args(argv)
    if a.system in SYSTEMS:
        device_capture(a.out, a.system, a.train_seconds, a.validation_seconds, a.seed)
    else:
        ir_capture(a.out, a.system, a.seed)
    print(f"wrote {a.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
