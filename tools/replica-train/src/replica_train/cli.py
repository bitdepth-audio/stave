"""replica-train <capture_dir> --arch lite --out model.replica.json

Trains a model of the captured device and prints its validation ESR.
Exit status: 0 trained, 2 bad input, 3 memory guard tripped, 4 the
validation ESR missed --require-esr."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path


def parse(argv=None) -> argparse.Namespace:
    p = argparse.ArgumentParser(prog="replica-train", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("capture", type=Path, help="capture folder (capture.json, input.wav, output.wav)")
    p.add_argument("--arch", default="lite", help="nano | lite | standard (WaveNet) or lstm16 | lstm24 | lstm32")
    p.add_argument("--out", type=Path, help="model file (default <capture>/<device>-<arch>.replica.json)")
    p.add_argument("--name", help="model name shown in the plugin (default: the capture's device)")
    p.add_argument("--epochs", type=int, default=200, help="epoch budget (default 200)")
    p.add_argument("--minutes", type=float, help="wall-clock budget")
    p.add_argument("--batch", type=int, default=16)
    p.add_argument("--chunk", type=int, default=8192, help="output samples per training window")
    p.add_argument("--lr", type=float, default=3e-3)
    p.add_argument("--pre-emphasis", type=float, default=0.85, help="ESR pre-emphasis coefficient (0 = off)")
    p.add_argument("--mrstft", type=float, default=0.0, help="weight of the multi-resolution STFT loss (0 = off)")
    p.add_argument("--patience", type=int, default=12, help="early stop after this many epochs without improvement")
    p.add_argument("--target-esr", type=float, help="stop as soon as the validation ESR reaches this")
    p.add_argument("--require-esr", type=float, help="exit 4 if the validation ESR misses this")
    p.add_argument("--seed", type=int, default=0)
    p.add_argument("--max-gb", type=float, default=4.0, help="resident-memory cap; exceeding it exits cleanly (default 4)")
    p.add_argument("--golden", type=Path, help="also write a golden test vector (input + expected output) here")
    p.add_argument("--quiet", action="store_true")
    return p.parse_args(argv)


def main(argv=None) -> int:
    args = parse(argv)
    from . import guard

    guard.install(args.max_gb)

    import mlx.core as mx
    from mlx.utils import tree_flatten

    from . import capture, export, models
    from .train import Options, train

    try:
        cap = capture.load(args.capture)
        model = models.build(args.arch, seed=args.seed)
    except (capture.CaptureError, ValueError) as e:
        print(f"replica-train: {e}", file=sys.stderr)
        return 2
    rf = model.receptive_field
    train_s = sum(s.len for s in cap.role("train")) / cap.sample_rate
    val_s = sum(s.len for s in cap.role("validation")) / cap.sample_rate
    if not args.quiet:
        print(f"capture {cap.device!r}: {cap.sample_rate} Hz, train {train_s:.1f} s, validation {val_s:.1f} s")
        print(f"model {args.arch}: {sum(v.size for _, v in tree_flatten(model.parameters()))} weights, receptive field {rf}")
    opt = Options(
        epochs=args.epochs, minutes=args.minutes, batch=args.batch, chunk=args.chunk, lr=args.lr,
        pre_emphasis=args.pre_emphasis, mrstft=args.mrstft, patience=args.patience,
        target_esr=args.target_esr, seed=args.seed, quiet=args.quiet,
    )
    result = train(model, cap, opt)

    # Export on the CPU: the stored state and the golden vector in exact f32.
    mx.set_default_device(mx.cpu)
    if model.kind == "lstm":
        model.settle(cap.sample_rate)
    metrics = {
        "validation_esr": result.validation_esr,
        "train_loss": result.train_esr,
        "loss": f"ESR(pre-emphasis {args.pre_emphasis})" + (f" + {args.mrstft}·MRSTFT" if args.mrstft else ""),
        "epochs": result.epochs,
        "best_epoch": result.best_epoch,
        "seconds": round(result.seconds, 1),
        "seed": args.seed,
        "peak_rss_mb": round(guard.peak_rss_mb(), 1),
    }
    out = args.out or args.capture / f"{cap.device.replace(' ', '-').lower()}-{args.arch}.replica.json"
    export.write(out, export.document(model, cap, metrics, args.name))
    if args.golden:
        args.golden.write_text(json.dumps(export.golden(model, cap.sample_rate)))
    print(f"validation ESR {result.validation_esr:.6f}  (best epoch {result.best_epoch}/{result.epochs}, "
          f"{result.seconds:.0f} s, peak RSS {guard.peak_rss_mb():.0f} MB)")
    print(f"wrote {out}")
    if args.require_esr is not None and result.validation_esr > args.require_esr:
        print(f"replica-train: validation ESR {result.validation_esr:.6f} misses {args.require_esr}", file=sys.stderr)
        return 4
    return 0


if __name__ == "__main__":
    sys.exit(main())
