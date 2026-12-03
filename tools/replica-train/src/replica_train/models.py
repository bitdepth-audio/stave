"""The two architectures, in MLX, with their exact streaming semantics
and their export to the flat weight list stave's inference reads.

The network document a Replica model embeds is a `.nam`-layout network
(see docs/replica-model-format.md in the stave repo): stave-dsp's
`learned::nam` reader builds the Rust network from it, so the forward
pass below is written to be that reader's network, operation for
operation:

WaveNet (one or more layer arrays; each):

    r     = rechannel(x_in)                       1x1, no bias
    head  = head_in (previous array's head out) or 0
    per layer (kernel K, dilation d):
        z     = dilated_conv(r) + b + mixer(x)    causal; mixer 1x1 of the mono input
        a     = tanh(z[:C]) * sigmoid(z[C:])      gated (or tanh(z))
        r    += layer1x1(a) + b1                  residual
        head += a                                 skip
    head_out = head_rechannel(head) [+ b]         1x1
    y = head_scale * head_out (last array)

LSTM: PyTorch cell order (i, f, g, o) on [x, h], one summed bias,
a linear head on the last layer's h; the stored starting state is the
state one second of silence leaves.

Training runs the convolutions "valid" over windows that carry
`receptive_field - 1` samples of context, which is exactly the
streaming network's output once its history is full.
"""

from __future__ import annotations

import math
from dataclasses import dataclass, field

import mlx.core as mx
import mlx.nn as nn
import numpy as np

# Layer-array shapes per size preset: (channels, head_size/next channels, dilations).
_D10 = [1, 2, 4, 8, 16, 32, 64, 128, 256, 512]
_D7 = [1, 2, 4, 8, 16, 32, 64]
_D13 = [128, 256, 512, 1, 2, 4, 8, 16, 32, 64, 128, 256, 512]
WAVENET_SIZES = {
    "nano": (4, 2, _D7, _D13),
    "lite": (12, 6, _D7, _D13),
    "standard": (16, 8, _D10, _D10),
}
LSTM_SIZES = {"lstm16": 16, "lstm24": 24, "lstm32": 32}
HEAD_SCALE = 0.02
KERNEL = 3


def _uniform(shape, fan_in, rng: np.random.Generator) -> mx.array:
    bound = 1.0 / math.sqrt(fan_in)
    return mx.array(rng.uniform(-bound, bound, size=shape).astype(np.float32))


def _f(a) -> list[float]:
    """Exact f32 values as Python floats (repr round-trips them)."""
    return [float(v) for v in np.asarray(a, dtype=np.float32).ravel()]


# ----------------------------------------------------------------- WaveNet


class LayerArray(nn.Module):
    def __init__(self, input_size, channels, head_size, dilations, head_bias, gated, rng):
        super().__init__()
        self.input_size, self.channels, self.head_size = input_size, channels, head_size
        self._dilations, self.head_bias, self.gated = list(dilations), head_bias, gated
        mid = 2 * channels if gated else channels
        # MLX conv weights are (out, K, in).
        self.rechannel = _uniform((channels, 1, input_size), input_size, rng)
        self.conv_w = [_uniform((mid, KERNEL, channels), channels * KERNEL, rng) for _ in dilations]
        self.conv_b = [_uniform((mid,), channels * KERNEL, rng) for _ in dilations]
        self.mixer = [_uniform((mid, 1, 1), 1, rng) for _ in dilations]
        self.l1x1_w = [_uniform((channels, 1, channels), channels, rng) for _ in dilations]
        self.l1x1_b = [_uniform((channels,), channels, rng) for _ in dilations]
        self.head_w = _uniform((head_size, 1, channels), channels, rng)
        if head_bias:
            self.head_b = _uniform((head_size,), channels, rng)

    def span(self) -> int:
        return sum((KERNEL - 1) * d for d in self._dilations)

    def __call__(self, x_in, cond, head_in):
        c = self.channels
        r = mx.conv1d(x_in, self.rechannel)
        acts = []
        for w, b, m, lw, lb, d in zip(self.conv_w, self.conv_b, self.mixer, self.l1x1_w, self.l1x1_b, self._dilations):
            z = mx.conv1d(r, w, dilation=d) + b
            n = z.shape[1]
            z = z + mx.conv1d(cond[:, -n:], m)
            a = mx.tanh(z[..., :c]) * mx.sigmoid(z[..., c:]) if self.gated else mx.tanh(z)
            acts.append(a)
            r = r[:, -n:] + mx.conv1d(a, lw) + lb
        n = r.shape[1]
        head = head_in[:, -n:] if head_in is not None else None
        for a in acts:
            head = a[:, -n:] if head is None else head + a[:, -n:]
        out = mx.conv1d(head, self.head_w)
        if self.head_bias:
            out = out + self.head_b
        return r, out

    def config(self) -> dict:
        return {
            "input_size": self.input_size,
            "condition_size": 1,
            "channels": self.channels,
            "head_size": self.head_size,
            "head_bias": self.head_bias,
            "kernel_size": KERNEL,
            "dilations": self._dilations,
            "activation": "Tanh",
            "gated": self.gated,
        }

    def weights(self) -> list[float]:
        t = lambda w: np.transpose(np.array(w), (0, 2, 1))  # (out, K, in) -> (out, in, K)
        out = _f(t(self.rechannel))
        for w, b, m, lw, lb in zip(self.conv_w, self.conv_b, self.mixer, self.l1x1_w, self.l1x1_b):
            out += _f(t(w)) + _f(b) + _f(t(m)) + _f(t(lw)) + _f(lb)
        out += _f(t(self.head_w))
        if self.head_bias:
            out += _f(self.head_b)
        return out


class WaveNet(nn.Module):
    kind = "wavenet"

    def __init__(self, size: str = "lite", gated: bool = True, seed: int = 0):
        super().__init__()
        if size not in WAVENET_SIZES:
            raise ValueError(f"WaveNet size {size!r}: one of {', '.join(WAVENET_SIZES)}")
        rng = np.random.default_rng(seed)
        c1, c2, d0, d1 = WAVENET_SIZES[size]
        self.size_name, self.gated = size, gated
        self.arrays = [
            LayerArray(1, c1, c2, d0, False, gated, rng),
            LayerArray(c1, c2, 1, d1, True, gated, rng),
        ]

    @property
    def receptive_field(self) -> int:
        return 1 + sum(a.span() for a in self.arrays)

    def __call__(self, x):
        """x: (B, T) → (B, T - receptive_field + 1)."""
        x = x[..., None]
        inp, head = x, None
        for a in self.arrays:
            inp, head = a(inp, x, head)
        return HEAD_SCALE * head[..., 0]

    def hyperparameters(self) -> dict:
        c1, c2, d0, d1 = WAVENET_SIZES[self.size_name]
        return {"size": self.size_name, "channels": [c1, c2], "kernel_size": KERNEL, "dilations": [d0, d1],
                "gated": self.gated, "activation": "Tanh", "head_scale": HEAD_SCALE,
                "receptive_field": self.receptive_field}

    def network(self, sample_rate: int) -> dict:
        weights = []
        for a in self.arrays:
            weights += a.weights()
        weights.append(HEAD_SCALE)
        return {
            "version": "0.5.4",
            "architecture": "WaveNet",
            "sample_rate": sample_rate,
            "config": {"layers": [a.config() for a in self.arrays], "head": None, "head_scale": HEAD_SCALE},
            "weights": weights,
        }

    def stream(self, x: np.ndarray) -> np.ndarray:
        """The streaming network's output from rest (infinite silence
        before the first sample): `x` with receptive_field − 1 zeros of
        history."""
        pad = np.concatenate([np.zeros(self.receptive_field - 1, np.float32), x.astype(np.float32)])
        return np.array(self(mx.array(pad)[None]))[0]


# -------------------------------------------------------------------- LSTM


class LSTM(nn.Module):
    kind = "lstm"

    def __init__(self, hidden: int = 16, layers: int = 1, seed: int = 0):
        super().__init__()
        rng = np.random.default_rng(seed)
        self.hidden, self.num_layers = hidden, layers
        self.w = []
        self.b = []
        for l in range(layers):
            inputs = 1 if l == 0 else hidden
            self.w.append(_uniform((4 * hidden, inputs + hidden), hidden, rng))
            b = np.array(_uniform((4 * hidden,), hidden, rng))
            b[hidden:2 * hidden] += 1.0  # forget-gate bias: remember by default
            self.b.append(mx.array(b))
        self.head_w = _uniform((hidden,), hidden, rng)
        self.head_b = mx.zeros((1,))
        # The starting state (set at export: one second of silence).
        self._h0 = [np.zeros(hidden, np.float32) for _ in range(layers)]
        self._c0 = [np.zeros(hidden, np.float32) for _ in range(layers)]

    receptive_field = 1

    def run(self, x, state=None):
        """x: (B, T) → (y (B, T), final state)."""
        bsz, steps = x.shape
        h_dim = self.hidden
        seq = x[..., None]
        finals = []
        for l in range(self.num_layers):
            inputs = seq.shape[-1]
            w = self.w[l]
            wx, wh = w[:, :inputs], w[:, inputs:]
            proj = seq @ wx.T + self.b[l]  # (B, T, 4H)
            if state is None:
                h = mx.zeros((bsz, h_dim))
                c = mx.zeros((bsz, h_dim))
            else:
                h, c = state[l]
            hs = []
            for t in range(steps):
                g = proj[:, t] + h @ wh.T
                i = mx.sigmoid(g[:, :h_dim])
                f = mx.sigmoid(g[:, h_dim:2 * h_dim])
                gg = mx.tanh(g[:, 2 * h_dim:3 * h_dim])
                o = mx.sigmoid(g[:, 3 * h_dim:])
                c = f * c + i * gg
                h = o * mx.tanh(c)
                hs.append(h)
            seq = mx.stack(hs, axis=1)
            finals.append((h, c))
        y = seq @ self.head_w + self.head_b
        return y, finals

    def __call__(self, x):
        return self.run(x)[0]

    def settle(self, sample_rate: int) -> None:
        """Record the state one second of silence leaves (the stored
        starting state)."""
        _, finals = self.run(mx.zeros((1, sample_rate)))
        self._h0 = [np.array(h[0]) for h, _ in finals]
        self._c0 = [np.array(c[0]) for _, c in finals]

    def hyperparameters(self) -> dict:
        return {"size": f"lstm{self.hidden}", "hidden_size": self.hidden, "num_layers": self.num_layers}

    def network(self, sample_rate: int) -> dict:
        weights = []
        for l in range(self.num_layers):
            weights += _f(self.w[l]) + _f(self.b[l]) + _f(self._h0[l]) + _f(self._c0[l])
        weights += _f(self.head_w) + _f(self.head_b)
        return {
            "version": "0.5.4",
            "architecture": "LSTM",
            "sample_rate": sample_rate,
            "config": {"input_size": 1, "hidden_size": self.hidden, "num_layers": self.num_layers},
            "weights": weights,
        }

    def stream(self, x: np.ndarray) -> np.ndarray:
        """From the stored starting state, as the plugin runs it."""
        state = [(mx.array(h)[None], mx.array(c)[None]) for h, c in zip(self._h0, self._c0)]
        y, _ = self.run(mx.array(x.astype(np.float32))[None], state)
        return np.array(y)[0]


def build(arch: str, seed: int = 0) -> nn.Module:
    """`arch`: a WaveNet size (nano, lite, standard) or lstm16/24/32."""
    if arch in WAVENET_SIZES:
        return WaveNet(arch, seed=seed)
    if arch in LSTM_SIZES:
        return LSTM(LSTM_SIZES[arch], seed=seed)
    if arch == "lstm":
        return LSTM(16, seed=seed)
    raise ValueError(f"--arch {arch!r}: one of {', '.join([*WAVENET_SIZES, *LSTM_SIZES])}")
