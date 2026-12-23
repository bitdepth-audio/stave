#!/usr/bin/env bash
# The signing audit of shipped files: scripts/ship/audit.py says what it
# checks and how.
#
#   scripts/ship/audit.sh [--md FILE] [--json FILE] <artifact>...
set -euo pipefail
exec python3 -I "$(dirname "$0")/audit.py" "$@"
