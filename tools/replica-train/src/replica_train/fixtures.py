"""Golden fixtures for the plugin's inference tests: a model of every
size preset (seeded random weights; parity does not depend on training)
in the Replica format, each with a golden vector — the trainer's own
streaming output for a fixed input, from rest.

    uv run python -m replica_train.fixtures <out_dir> [--sizes nano,lite,standard,lstm16,lstm32]
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path


def main(argv=None) -> int:
    p = argparse.ArgumentParser(prog="replica-fixtures", description=__doc__)
    p.add_argument("out", type=Path)
    p.add_argument("--sizes", default="nano,lite,standard,lstm16,lstm32")
    p.add_argument("--rate", type=int, default=48_000)
    a = p.parse_args(argv)

    from . import guard

    guard.install(2.0)
    import mlx.core as mx

    from . import export, models

    mx.set_default_device(mx.cpu)
    a.out.mkdir(parents=True, exist_ok=True)
    for arch in a.sizes.split(","):
        model = models.build(arch, seed=1)
        if model.kind == "lstm":
            model.settle(a.rate)
        doc = model.network(a.rate)
        doc["metadata"] = {"name": f"Fixture {arch}", "modeled_by": "replica-train fixtures"}
        doc["replica"] = {
            "format": export.FORMAT,
            "version": export.VERSION,
            "name": f"Fixture {arch}",
            "architecture": model.kind,
            "size": model.hyperparameters()["size"],
            "sample_rate": a.rate,
            "hyperparameters": model.hyperparameters(),
            "calibration": {"input_dbfs": -12.0},
            "metrics": {"validation_esr": None},
        }
        export.write(a.out / f"{arch}.replica.json", doc)
        (a.out / f"{arch}.golden.json").write_text(json.dumps(export.golden(model, a.rate)))
        print(f"wrote {arch}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
