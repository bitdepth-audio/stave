"""A capture folder: `capture.json` + `input.wav` + `output.wav` (kind
"device") or `ir.wav` (kind "ir"). The audio stays memory-mapped;
training windows are drawn from it on demand."""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from pathlib import Path

import numpy as np

from . import wav

FORMAT_VERSION = 1


class CaptureError(ValueError):
    pass


@dataclass
class Segment:
    name: str
    start: int
    len: int
    role: str


@dataclass
class Capture:
    path: Path
    meta: dict
    sample_rate: int
    x: np.ndarray  # input, mono f32 (memory-mapped)
    y: np.ndarray  # output, mono f32 (memory-mapped)
    segments: list[Segment] = field(default_factory=list)

    def role(self, role: str) -> list[Segment]:
        return [s for s in self.segments if s.role == role]

    @property
    def device(self) -> str:
        return str(self.meta.get("device", self.path.name))


def load(path: str | Path) -> Capture:
    path = Path(path)
    try:
        meta = json.loads((path / "capture.json").read_text())
    except FileNotFoundError:
        raise CaptureError(f"{path}: no capture.json")
    if meta.get("version") != FORMAT_VERSION:
        raise CaptureError(f"{path}: capture.json version {meta.get('version')!r}, expected {FORMAT_VERSION}")
    if meta.get("kind") != "device":
        raise CaptureError(f"{path}: kind {meta.get('kind')!r}; only device captures train a model (an IR loads as is)")
    if meta.get("quality", {}).get("clipped"):
        raise CaptureError(f"{path}: the capture clipped; recapture at a lower send level")
    rate = int(meta["sample_rate"])
    xi, yo = wav.read(path / "input.wav"), wav.read(path / "output.wav")
    for name, w in (("input.wav", xi), ("output.wav", yo)):
        if w.sample_rate != rate:
            raise CaptureError(f"{path}: {name} is {w.sample_rate} Hz, capture.json says {rate}")
    if xi.frames != yo.frames:
        raise CaptureError(f"{path}: input ({xi.frames}) and output ({yo.frames}) lengths differ")
    if yo.channels != 1:
        # A stereo return trains on its first channel (models are mono).
        pass
    segments = [Segment(s["name"], int(s["start"]), int(s["len"]), s["role"]) for s in meta.get("segments", [])]
    for s in segments:
        if s.start < 0 or s.start + s.len > xi.frames:
            raise CaptureError(f"{path}: segment {s.name!r} runs past the audio")
    cap = Capture(path, meta, rate, xi.channel(0), yo.channel(0), segments)
    if not cap.role("train"):
        raise CaptureError(f"{path}: no train segment")
    if not cap.role("validation"):
        # Hold out the last 10 % of the last train segment.
        t = cap.role("train")[-1]
        hold = t.len // 10
        t.len -= hold
        cap.segments.append(Segment(t.name + "-holdout", t.start + t.len, hold, "validation"))
    return cap
