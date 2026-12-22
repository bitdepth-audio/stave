#!/usr/bin/env bash
# The compatibility store (compat/) holds only what the host-pass
# pipeline recorded: every result names its ctrl run and agrees with its
# steps, its evidence is there and under the cap, and matrix.json is
# exactly what results/ merges to. compat/README.md is the schema.
#
#   scripts/check-compat.sh
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
exec python3 "$ROOT/scripts/compat.py" check --root "$ROOT/compat"
