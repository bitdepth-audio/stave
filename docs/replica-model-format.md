# Replica model format (`*.replica.json`), version 1

A Replica model is a neural model of one piece of hardware (an amp, a
preamp, a pedal, a processor) trained from a capture by
`tools/replica-train` and run by the Replica plugin
(`stave-plugins/plugins/replica`).

**One JSON document, UTF-8.** It is a complete Neural Amp Modeler
`.nam` document (format 0.5, legacy keys) with one extra top-level
member, `replica`. So:

* any `.nam` reader (stave-dsp's `learned::nam`, NAM's own plugin) loads
  a Replica model as an ordinary capture, ignoring `replica`;
* Replica loads any `.nam` file, showing less about it (no calibration,
  maybe no ESR).

Weights are JSON numbers holding **exact f32 values** (each written
with enough digits to round-trip to the same `f32`). A lite WaveNet is
about 11 000 weights, ~230 kB of text; nothing needs base64.

```json
{
  "version": "0.5.4",
  "architecture": "WaveNet",
  "sample_rate": 48000,
  "config": { ... },
  "weights": [0.0123, -0.4561, ...],
  "metadata": {
    "name": "Synthetic Tanh Amp",
    "modeled_by": "replica-train",
    "training": { "validation_esr": 0.0017 }
  },
  "replica": {
    "format": "replica-model",
    "version": 1,
    "name": "Synthetic Tanh Amp",
    "architecture": "wavenet",
    "size": "lite",
    "sample_rate": 48000,
    "hyperparameters": { ... },
    "calibration": {
      "input_dbfs": -12.0,
      "input_rms_dbfs": -13.0,
      "output_rms_dbfs": -9.4,
      "round_trip_frames": 123
    },
    "metrics": {
      "validation_esr": 0.0017,
      "train_loss": 0.0022,
      "loss": "ESR(pre-emphasis 0.85)",
      "epochs": 120,
      "best_epoch": 104,
      "seconds": 2700.0,
      "seed": 0,
      "peak_rss_mb": 160.0
    },
    "capture": { ...the capture's capture.json, verbatim... },
    "created": "2026-11-29T23:40:00Z"
  }
}
```

## The network (the `.nam` part)

| key            | meaning |
|----------------|---------|
| `version`      | `.nam` format version the document follows: `"0.5.4"`. |
| `architecture` | `"WaveNet"` or `"LSTM"`. |
| `sample_rate`  | The rate the model was trained at, Hz. |
| `config`       | The architecture's shape (below). |
| `weights`      | Every parameter, flat, in the order below. |
| `metadata`     | `.nam` metadata: `name`, `modeled_by`, `training.validation_esr`. |

### WaveNet

`config = {"layers": [array, ...], "head": null, "head_scale": s}`, each
layer array

```json
{"input_size": 1, "condition_size": 1, "channels": C, "head_size": H,
 "head_bias": false, "kernel_size": 3, "dilations": [1, 2, 4, ...],
 "activation": "Tanh", "gated": true}
```

The forward pass, per array (the first array's input is the mono input
`x`; each later array's input is the previous array's residual path, and
its head sum starts from the previous array's head output):

```text
r     = rechannel(input)                     1x1 conv, no bias   (C × input_size)
head  = previous head output, or 0
per layer (kernel K, dilation d):
    z    = dilated_causal_conv(r) + b + mixer(x)   conv (2C × C × K) + bias (2C); mixer 1x1 of x, no bias (2C × 1)
    a    = tanh(z[0:C]) · sigmoid(z[C:2C])         gated (with "gated": false, a = tanh(z), z has C rows)
    r   += layer1x1(a) + b1                        1x1 conv (C × C) + bias (C)
    head += a
head_out = head_rechannel(head) [+ bias]     1x1 conv (H × C) [+ bias (H) when head_bias]
y = head_scale · head_out                    (last array, H = 1)
```

Convolutions are PyTorch `Conv1d` cross-correlations streamed causally:
tap `K−1` is the current sample, tap `k` is `(K−1−k)·d` samples back.
Before the first sample the network is at rest: the state infinite
silence leaves.

Weight order, per array: rechannel weight `(C, input_size, 1)`; per
layer: conv weight `(2C, C, K)`, conv bias `(2C)`, mixer weight
`(2C, 1, 1)`, layer1x1 weight `(C, C, 1)`, layer1x1 bias `(C)`; then
the head rechannel weight `(H, C, 1)` and, when `head_bias`, its bias
`(H)`. After the last array: `head_scale` (one number, which overrides
the config's). Every tensor is row-major in PyTorch's `(out, in, taps)`
layout.

Size presets (`replica.size`):

| size       | arrays: channels → head, dilations (kernel 3, gated)                     | receptive field |
|------------|---------------------------------------------------------------------------|-----------------|
| `nano`     | 4 → 2, [1..64]; 2 → 1, [128, 256, 512, 1..512]                            | 4093 |
| `lite`     | 12 → 6, [1..64]; 6 → 1, [128, 256, 512, 1..512]                           | 4093 |
| `standard` | 16 → 8, [1..512]; 8 → 1, [1..512]                                         | 4093 |

### LSTM

`config = {"input_size": 1, "hidden_size": H, "num_layers": L}`. Each
layer, PyTorch's cell with gates in PyTorch's order on `[x, h]`:

```text
[i f g o] = W · [x, h] + b
c' = σ(f)·c + σ(i)·tanh(g)
h' = σ(o)·tanh(c')
y  = w · h_last + b_head
```

Weight order, per layer: `W` `(4H, I + H)` row-major, `b` `(4H)` (one
summed bias), the starting hidden state `h0` `(H)` and cell state `c0`
`(H)`; then the head weight `(H)` and bias `(1)`. The starting state is
the state one second of silence leaves; a reset returns to it.

Size presets: `lstm16`, `lstm24`, `lstm32` (one layer of 16/24/32).

## The `replica` block

| key               | meaning |
|-------------------|---------|
| `format`          | `"replica-model"`. |
| `version`         | `1` (this document). A reader refuses a newer major version's semantics it does not know; unknown keys are ignored. |
| `name`            | What the plugin shows. |
| `architecture`    | `"wavenet"` or `"lstm"`. |
| `size`            | The size preset (`nano`, `lite`, `standard`, `lstm16`, …). |
| `sample_rate`     | Training rate, Hz (same as the top-level one). |
| `hyperparameters` | The architecture's shape as the trainer describes it (channels, dilations, receptive field, hidden size …). |
| `calibration`     | Levels (below). |
| `metrics`         | How training went (below). |
| `capture`         | The capture's `capture.json`, verbatim (device, signal, send level, segments, quality). |
| `created`         | UTC timestamp, ISO 8601. |

### Calibration

| key                 | meaning |
|---------------------|---------|
| `input_dbfs`        | The capture's **send level**, dBFS (`capture.json` `send_level_dbfs`): the digital level of the capture signal's reference as it was sent to the hardware. The model maps digital input to digital output exactly as the hardware did at that send level, so the plugin's INPUT at 0 dB drives the model the way the capture drove the hardware; the plugin marks this level on its drive meter. |
| `input_rms_dbfs`    | RMS level of the calibration segment (or the whole capture) as sent. |
| `output_rms_dbfs`   | RMS level of the hardware's return over the same audio. |
| `round_trip_frames` | The interface latency the capture removed. |

The model's output is the hardware's return at its captured digital
level (no normalisation); the plugin's OUTPUT is a trim on top.

### Metrics

| key              | meaning |
|------------------|---------|
| `validation_esr` | Error-to-signal ratio `Σ(y − ŷ)² / Σy²` over the capture's **validation** segments, plain (no pre-emphasis), of the best epoch's weights. Below 0.01 is a close model; below 0.001 is hard to tell apart. |
| `train_loss`     | The last epoch's mean training loss. |
| `loss`           | The training loss: ESR on a first-order pre-emphasis high-pass `y[n] − a·y[n−1]` (Wright & Välimäki 2020), plus optionally a multi-resolution STFT loss. |
| `epochs`, `best_epoch` | Epochs run; the epoch whose weights were kept (early stopping on validation ESR). |
| `seconds`        | Training wall time. |
| `seed`           | The seed (runs are deterministic for a seed). |
| `peak_rss_mb`    | The trainer's peak resident memory. |

## Golden vectors

`replica-train --golden <file>` (and `python -m replica_train.fixtures`)
write `{"input": [...], "output": [...]}`: a fixed input and the
trainer's own streaming forward pass from rest, in f32 on the CPU. The
plugin's tests (`plugins/replica/tests/golden.rs`) hold its inference to
these within 1e-5.

## Sample rate

A model runs at `sample_rate`. At another host rate Replica runs an
LSTM with its trained time constants kept (stave-dsp
`RatePolicy::Interpolated`) and a WaveNet as is (`RatePolicy::Any`: its
learned filters move by the rate ratio), and its screen says so.
Capture at the rate you mix at.

## Impulse responses

Replica's IR slot loads plain WAV files (mono or stereo; PCM 16/24/32 or
float 32/64; up to 10 s, longer files are cut with a 50 ms fade) and the
`ir.wav` of a capture folder of kind `"ir"`. Responses are normalised to
unit energy and resampled to the host rate.

## Where the plugin looks

`~/Music/Bitdepth/Captures` (or `$REPLICA_CAPTURES`), three folders
deep: `*.replica.json` and `*.nam` for models; `*.wav` for responses
(except a capture's `input.wav`/`output.wav`; a capture folder's
`ir.wav` is named after its folder).

These are the files the face's two choosers list. A session or a host
can load a file from anywhere on disk (below); the chooser then names
it from what loaded and its step goes back to "none".

## Loading from a host

Replica's saved state keeps the chosen files by path, as text (the
plugin's extra state):

```text
replica-state 1
model=/any/path/Amp.nam
ir=/any/path/Cab.wav
```

An empty value unloads that slot; a line left out leaves it as it is.
A host loads any `.nam`, `.replica.json` or `.wav` it chooses by handing
Replica (VST3 `setState`, CLAP `state.load`) its current state (from
`getState`) with the extra state replaced by that text, little-endian:

```text
"STVE" | u32 1 (format) | u32 state version (the current chunk's)
u32 1 (PARAMS) | u32 byte length | the current knob values, unchanged
u32 2 (EXTRA) | u32 byte length | the text
u32 0 | u32 0 (end)
```

The PARAMS section is what keeps the knobs: stave gives a parameter a
chunk never mentions its default (exact state for presets and undo), so
a chunk with the text alone resets every knob, which is right only for
a Replica just added. The file is read and
built on Replica's loader thread and handed to the audio thread through
its lock-free exchange, crossfaded, exactly like a choice on the face;
the next `getState` returns the whole state with the new path. Bloom
(tools/bitdepth-daw, `models/replica.rs`) adds Replica this way when a
model is dropped on a track, and lays the text over an existing
Replica's state when one is already there; Replica's own `host_chunk`
builds the same bytes. States saved before this section was written load unchanged.
