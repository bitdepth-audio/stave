"""Losses: ESR (error-to-signal ratio) with a first-order pre-emphasis
high-pass (Wright & Välimäki 2020), and an optional multi-resolution
STFT loss (spectral convergence + log-magnitude L1, Yamamoto et al.
2020)."""

from __future__ import annotations

import mlx.core as mx
import numpy as np

EPS = 1e-8


def pre_emphasis(x: mx.array, coeff: float) -> mx.array:
    """y[n] = x[n] − coeff·x[n−1] along the last axis (drops sample 0)."""
    if coeff == 0.0:
        return x
    return x[..., 1:] - coeff * x[..., :-1]


def esr(pred: mx.array, target: mx.array, coeff: float = 0.0) -> mx.array:
    p, t = pre_emphasis(pred, coeff), pre_emphasis(target, coeff)
    return mx.sum((t - p) ** 2) / (mx.sum(t**2) + EPS)


_RESOLUTIONS = ((512, 128), (1024, 256), (2048, 512))


def _mag(x: mx.array, n: int, hop: int) -> mx.array:
    frames = (x.shape[-1] - n) // hop + 1
    idx = mx.arange(frames)[:, None] * hop + mx.arange(n)[None, :]
    win = mx.array(np.hanning(n).astype(np.float32))
    return mx.abs(mx.fft.rfft(x[..., idx] * win, axis=-1)) + 1e-7


def mrstft(pred: mx.array, target: mx.array) -> mx.array:
    total = mx.array(0.0)
    count = 0
    for n, hop in _RESOLUTIONS:
        if pred.shape[-1] < n:
            continue
        p, t = _mag(pred, n, hop), _mag(target, n, hop)
        sc = mx.sqrt(mx.sum((t - p) ** 2)) / (mx.sqrt(mx.sum(t**2)) + EPS)
        mag = mx.mean(mx.abs(mx.log(t) - mx.log(p)))
        total = total + sc + mag
        count += 1
    return total / max(count, 1)


def esr_np(pred: np.ndarray, target: np.ndarray) -> float:
    pred, target = pred.astype(np.float64), target.astype(np.float64)
    return float(np.sum((target - pred) ** 2) / (np.sum(target**2) + EPS))
