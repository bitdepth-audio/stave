"""The Replica model file (docs/replica-model-format.md in the stave repo)
and the golden test vector the plugin's inference is checked against."""

from __future__ import annotations

import json
import time
from pathlib import Path

import numpy as np

from .capture import Capture

FORMAT = "replica-model"
VERSION = 1


def _level_dbfs(x: np.ndarray) -> float:
    rms = float(np.sqrt(np.mean(np.asarray(x, dtype=np.float64) ** 2))) if len(x) else 0.0
    return 20.0 * np.log10(max(rms, 1e-12))


def calibration(cap: Capture) -> dict:
    """The send level the capture was made at (the plugin's INPUT reads
    relative to it) and the levels of the calibration segment (or the
    whole capture when there is none)."""
    segs = cap.role("calibration")
    if segs:
        s = segs[0]
        x, y = cap.x[s.start:s.start + s.len], cap.y[s.start:s.start + s.len]
    else:
        x, y = cap.x, cap.y
    return {
        "input_dbfs": float(cap.meta.get("send_level_dbfs", 0.0)),
        "input_rms_dbfs": round(_level_dbfs(x), 3),
        "output_rms_dbfs": round(_level_dbfs(y), 3),
        "round_trip_frames": int(cap.meta.get("round_trip_frames", 0)),
    }


def document(model, cap: Capture, metrics: dict, name: str | None = None) -> dict:
    """A Replica model: a complete `.nam` document (version,
    architecture, config, weights, sample_rate, metadata) plus a
    `replica` block with what Replica shows and calibrates by."""
    name = name or cap.device
    doc = model.network(cap.sample_rate)
    doc["metadata"] = {
        "name": name,
        "modeled_by": "replica-train",
        "training": {"validation_esr": metrics.get("validation_esr")},
    }
    doc["replica"] = {
        "format": FORMAT,
        "version": VERSION,
        "name": name,
        "architecture": model.kind,
        "size": model.hyperparameters()["size"],
        "sample_rate": cap.sample_rate,
        "hyperparameters": model.hyperparameters(),
        "calibration": calibration(cap),
        "metrics": metrics,
        "capture": cap.meta,
        "created": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    return doc


def write(path: str | Path, doc: dict) -> None:
    Path(path).write_text(json.dumps(doc, separators=(",", ":")))


def golden(model, sample_rate: int, frames: int = 4096, seed: int = 7) -> dict:
    """A test vector: a decaying chord plus noise at guitar levels from
    rest, and the trainer's own streaming output for it."""
    rng = np.random.default_rng(seed)
    t = np.arange(frames) / sample_rate
    x = 0.4 * np.exp(-3.0 * t) * (np.sin(2 * np.pi * 110 * t) + 0.6 * np.sin(2 * np.pi * 164.8 * t))
    x = (x + 0.05 * rng.standard_normal(frames)).astype(np.float32)
    y = model.stream(x)
    return {"input": [float(v) for v in x], "output": [float(v) for v in np.asarray(y, np.float32)]}
