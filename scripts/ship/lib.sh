# Shared by the scripts/ship scripts (sourced, not run): the repository
# root as the working directory, the release version, and `run`/`write`,
# which print each step and, under --dry-run, only print it.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"
DRY_RUN=0
# The version every release artefact carries: the DAW's Cargo version.
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' tools/bitdepth-daw/Cargo.toml | head -1)
OUT=build/ship
APP=build/Bloom.app

run() {
  printf '+'
  printf ' %q' "$@"
  printf '\n'
  if (( ! DRY_RUN )); then "$@"; fi
}

# Write stdin to the file $1 (shown instead under --dry-run).
write() {
  if (( DRY_RUN )); then
    echo "+ write $1:"
    sed 's/^/    /'
  else
    cat > "$1"
  fi
}

# The art tool (scripts/ship/art.swift), compiled once per run.
art_tool() {
  run mkdir -p "$OUT"
  run swiftc -O -o "$OUT/art" scripts/ship/art.swift
}
