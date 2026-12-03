"""The training loop: random windows from the train segments (drawn from
the memory-mapped capture, a batch at a time), Adam, validation ESR on
the validation segments after every epoch, early stopping on it, the
best weights kept. Deterministic for a seed."""

from __future__ import annotations

import math
import sys
import time
from dataclasses import dataclass

import mlx.core as mx
import mlx.nn as nn
import mlx.optimizers as optim
import numpy as np
from mlx.utils import tree_flatten, tree_map

from .capture import Capture, Segment
from .loss import esr, esr_np, mrstft


@dataclass
class Options:
    epochs: int = 200
    minutes: float | None = None
    batch: int = 16
    # Output samples per training window (context is added on top).
    chunk: int = 8192
    lr: float = 3e-3
    lr_decay: float = 0.98
    pre_emphasis: float = 0.85
    mrstft: float = 0.0
    patience: int = 12
    target_esr: float | None = None
    seed: int = 0
    # LSTM: samples run before the loss counts (state warm-up).
    burn_in: int = 1024
    quiet: bool = False


@dataclass
class Result:
    validation_esr: float
    train_esr: float
    epochs: int
    best_epoch: int
    seconds: float
    history: list


class Windows:
    """Random (input, target) windows inside the train segments."""

    def __init__(self, cap: Capture, segments: list[Segment], context: int, length: int, rng: np.random.Generator):
        self.cap, self.context, self.length, self.rng = cap, context, length, rng
        self.segments = [s for s in segments if s.len > context + length]
        if not self.segments:
            raise ValueError(f"train segments are shorter than one window ({context + length} samples); use a smaller --chunk")
        lens = np.array([s.len - context - length for s in self.segments], dtype=np.float64)
        self.weights = lens / lens.sum()
        self.total = int(sum(s.len for s in self.segments))

    def batch(self, n: int) -> tuple[mx.array, mx.array]:
        xs, ys = [], []
        for _ in range(n):
            s = self.segments[self.rng.choice(len(self.segments), p=self.weights)]
            start = s.start + int(self.rng.integers(0, s.len - self.context - self.length))
            end = start + self.context + self.length
            xs.append(np.asarray(self.cap.x[start:end], dtype=np.float32))
            ys.append(np.asarray(self.cap.y[start + self.context:end], dtype=np.float32))
        return mx.array(np.stack(xs)), mx.array(np.stack(ys))


def validate(model, cap: Capture, segments: list[Segment], block: int = 65536) -> float:
    """ESR over every validation segment, plain (no pre-emphasis): the
    figure a capture is judged by. A WaveNet runs blocks with full
    history from the audio before them; an LSTM runs parallel blocks,
    each warmed up on the audio before it."""
    err = sig = 0.0
    is_lstm = getattr(model, "kind", "") == "lstm"
    ctx = 4096 if is_lstm else model.receptive_field - 1
    if is_lstm:
        block = 8192
    for s in segments:
        starts = list(range(s.start, s.start + s.len, block))
        for i in range(0, len(starts), 32 if is_lstm else 1):
            group = starts[i:i + (32 if is_lstm else 1)]
            xs, ys, lens = [], [], []
            for a in group:
                b = min(a + block, s.start + s.len)
                lo = max(a - ctx, 0)
                x = np.asarray(cap.x[lo:b], dtype=np.float32)
                x = np.concatenate([np.zeros(ctx - (a - lo), np.float32), x])
                x = np.pad(x, (0, ctx + block - len(x)))
                xs.append(x)
                ys.append(np.asarray(cap.y[a:b], dtype=np.float32))
                lens.append(b - a)
            out = np.array(model(mx.array(np.stack(xs))))
            for k, (y, n) in enumerate(zip(ys, lens)):
                pred = out[k, ctx:ctx + n] if is_lstm else out[k, :n]
                err += float(np.sum((y.astype(np.float64) - pred) ** 2))
                sig += float(np.sum(y.astype(np.float64) ** 2))
    return err / (sig + 1e-12)


def train(model: nn.Module, cap: Capture, opt: Options) -> Result:
    mx.random.seed(opt.seed)
    rng = np.random.default_rng(opt.seed)
    is_lstm = getattr(model, "kind", "") == "lstm"
    context = opt.burn_in if is_lstm else model.receptive_field - 1
    chunk = opt.chunk if not is_lstm else min(opt.chunk, 2048)
    windows = Windows(cap, cap.role("train"), context, chunk, rng)
    val_segments = cap.role("validation")
    steps_per_epoch = max(1, math.ceil(windows.total / (opt.batch * chunk)))

    def loss_fn(m, x, y):
        pred = m(x)
        if is_lstm:
            pred = pred[:, context:]
        loss = esr(pred, y, opt.pre_emphasis)
        if opt.mrstft > 0.0:
            loss = loss + opt.mrstft * mrstft(pred, y)
        return loss

    loss_and_grad = nn.value_and_grad(model, loss_fn)
    optimizer = optim.Adam(learning_rate=opt.lr)
    state = [model.state, optimizer.state]

    def _step(x, y):
        loss, grads = loss_and_grad(model, x, y)
        grads = tree_map(lambda g: mx.clip(g, -1.0, 1.0), grads)
        optimizer.update(model, grads)
        return loss

    # Compiled once per shape; the model and optimizer state are its
    # captured inputs and outputs.
    step = mx.compile(_step, inputs=state, outputs=state)

    best = (math.inf, 0, None)
    history = []
    started = time.time()
    deadline = started + opt.minutes * 60 if opt.minutes else math.inf
    epoch = 0
    train_esr = math.inf
    for epoch in range(1, opt.epochs + 1):
        losses = []
        for _ in range(steps_per_epoch):
            x, y = windows.batch(opt.batch)
            loss = step(x, y)
            mx.eval(state)
            losses.append(float(loss))
            if time.time() > deadline:
                break
        train_esr = float(np.mean(losses))
        val = validate(model, cap, val_segments)
        history.append({"epoch": epoch, "train_loss": train_esr, "validation_esr": val, "seconds": round(time.time() - started, 1)})
        improved = val < best[0]
        if improved:
            best = (val, epoch, {k: mx.array(v) for k, v in tree_flatten(model.parameters())})
        if not opt.quiet:
            mark = " *" if improved else ""
            print(f"epoch {epoch:4d}  train {train_esr:.5f}  val ESR {val:.6f}{mark}  ({time.time() - started:.0f}s)", flush=True)
        optimizer.learning_rate = optimizer.learning_rate * opt.lr_decay
        if opt.target_esr is not None and best[0] <= opt.target_esr:
            break
        if epoch - best[1] >= opt.patience:
            if not opt.quiet:
                print(f"early stop: no improvement for {opt.patience} epochs", flush=True)
            break
        if time.time() > deadline:
            if not opt.quiet:
                print("time budget reached", flush=True)
            break
    if best[2] is not None:
        model.load_weights(list(best[2].items()))
    return Result(best[0], train_esr, epoch, best[1], time.time() - started, history)
