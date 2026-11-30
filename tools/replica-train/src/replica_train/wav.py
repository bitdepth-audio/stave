"""Minimal RIFF/WAVE I/O. Reading maps the data chunk (`np.memmap`) so a
long capture is paged in on demand, never loaded whole; float32 and
16/24/32-bit PCM read, float32 writes."""

from __future__ import annotations

import struct
from dataclasses import dataclass
from pathlib import Path

import numpy as np


@dataclass
class Wav:
    sample_rate: int
    channels: int
    frames: int
    # (frames, channels) float32 view; memory-mapped when the file is f32.
    data: np.ndarray

    def channel(self, c: int = 0) -> np.ndarray:
        return self.data[:, c]


def read(path: str | Path) -> Wav:
    path = Path(path)
    with open(path, "rb") as f:
        head = f.read(12)
        if len(head) < 12 or head[:4] != b"RIFF" or head[8:12] != b"WAVE":
            raise ValueError(f"{path}: not a RIFF/WAVE file")
        fmt = None
        while True:
            ch = f.read(8)
            if len(ch) < 8:
                raise ValueError(f"{path}: no data chunk")
            cid, size = ch[:4], struct.unpack("<I", ch[4:])[0]
            if cid == b"fmt ":
                body = f.read(size)
                tag, channels, rate = struct.unpack("<HHI", body[:8])
                bits = struct.unpack("<H", body[14:16])[0]
                if tag == 0xFFFE and len(body) >= 26:
                    tag = struct.unpack("<H", body[24:26])[0]
                fmt = (tag, channels, rate, bits)
                if size % 2:
                    f.read(1)
            elif cid == b"data":
                if fmt is None:
                    raise ValueError(f"{path}: data before fmt")
                offset = f.tell()
                break
            else:
                f.seek(size + (size % 2), 1)
    tag, channels, rate, bits = fmt
    width = bits // 8
    frames = size // (width * channels)
    if tag == 3 and bits == 32:
        data = np.memmap(path, dtype="<f4", mode="r", offset=offset, shape=(frames, channels))
    elif tag == 1 and bits in (16, 32):
        raw = np.memmap(path, dtype=f"<i{width}", mode="r", offset=offset, shape=(frames, channels))
        data = (raw.astype(np.float32) / float(2 ** (bits - 1))).astype(np.float32)
    elif tag == 1 and bits == 24:
        raw = np.memmap(path, dtype=np.uint8, mode="r", offset=offset, shape=(frames, channels, 3))
        v = raw[..., 0].astype(np.int32) | (raw[..., 1].astype(np.int32) << 8) | (raw[..., 2].astype(np.int32) << 16)
        v = np.where(v >= 1 << 23, v - (1 << 24), v)
        data = (v.astype(np.float32) / float(1 << 23)).astype(np.float32)
    else:
        raise ValueError(f"{path}: unsupported WAV format tag {tag}, {bits} bits")
    return Wav(rate, channels, frames, data)


def write(path: str | Path, sample_rate: int, data: np.ndarray) -> None:
    """Write float32; `data` is (frames,) or (frames, channels)."""
    data = np.asarray(data, dtype="<f4")
    if data.ndim == 1:
        data = data[:, None]
    frames, channels = data.shape
    body = data.tobytes()
    with open(path, "wb") as f:
        f.write(b"RIFF" + struct.pack("<I", 36 + len(body)) + b"WAVE")
        f.write(b"fmt " + struct.pack("<IHHIIHH", 16, 3, channels, sample_rate, sample_rate * channels * 4, channels * 4, 32))
        f.write(b"data" + struct.pack("<I", len(body)))
        f.write(body)
