#!/usr/bin/env bash
# Build Bloom's Windows download: build/Bloom-<version>-windows-<arch>.zip,
# holding the folder Bloom-<version>/ with
#
#   Bloom.exe       the release `bitdepth.exe`: a GUI program (no console
#                   window when double-clicked) with its icon and version
#                   information (tools/bitdepth-daw/build.rs)
#   bloom-mcp.exe   the MCP server (docs/mcp.md); it starts the Bloom.exe
#                   beside it
#   LICENSE.txt     the GPL
#   Plugins/        the Bitdepth plugins (VST3 and CLAP) built from the
#                   stave-plugins checkout --plugins names
#                   (scripts/ship/bitdepth-plugins.sh); Bloom installs
#                   them for the user at launch
#
# There is no installer: unzip anywhere and run Bloom.exe. The last line
# printed is the zip's path, which scripts/ship/windows-verify.ps1 takes
# as -Zip.
#
#   scripts/ship/windows-zip.sh --plugins <stave-plugins checkout> [--dry-run]
#
# Run it under Git Bash, as CI's Windows jobs run bash. The two programs
# are Authenticode-signed when STAVE_WIN_SIGN_CERT names a .pfx (its
# password in STAVE_WIN_SIGN_PASSWORD; signtool on PATH), as
# scripts/package.sh signs plugins; without it they are unsigned and
# SmartScreen warns on first run.
set -euo pipefail
PLUGINS=
dry=()
while (( $# )); do
  case "$1" in
    --plugins) PLUGINS=$(cd "${2:?--plugins needs a stave-plugins checkout}" && pwd); shift ;;
    --dry-run) dry=(--dry-run) ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done
[[ -n $PLUGINS ]] || { echo "usage: $0 --plugins <stave-plugins checkout> [--dry-run]" >&2; exit 2; }
source "$(dirname "$0")/lib.sh"
source "$ROOT/scripts/lib/bundle-common.sh"
(( ${#dry[@]} )) && DRY_RUN=1
[[ $STAVE_OS == windows ]] || { echo "the Windows download is built on Windows (this is $STAVE_OS)" >&2; exit 2; }

NAME="Bloom-$VERSION"
DIR="$OUT/$NAME"
ZIP="build/$NAME-windows-$(vst3_arch).zip"

run cargo build --release --locked -p bitdepth-daw -p bloom-mcp
run rm -rf "$DIR" "$ZIP"
run mkdir -p "$DIR"
run cp target/release/bitdepth.exe "$DIR/Bloom.exe"
run cp target/release/bloom-mcp.exe "$DIR/bloom-mcp.exe"
run cp tools/bitdepth-daw/LICENSE "$DIR/LICENSE.txt"
scripts/ship/bitdepth-plugins.sh "$PLUGINS" "$DIR/Plugins" "${dry[@]}"

if [[ -n "${STAVE_WIN_SIGN_CERT:-}" ]]; then
  run windows_sign "$DIR/Bloom.exe"
  run windows_sign "$DIR/bloom-mcp.exe"
else
  echo "note: not Authenticode-signed (no STAVE_WIN_SIGN_CERT): SmartScreen warns on first run" >&2
fi

# Nothing that ships needs the Visual C++ Redistributable (.cargo/config.toml
# links the C runtime in).
if (( ! DRY_RUN )); then
  needs=$(find "$DIR" -type f \( -name '*.exe' -o -name '*.vst3' -o -name '*.clap' \) -exec grep -lai 'vcruntime140' {} + || true)
  [[ -z $needs ]] || { echo "error: these need the Visual C++ Redistributable (VCRUNTIME140.dll): $needs" >&2; exit 1; }
fi

# The copy that ships starts, and prints to a caller that gave it a pipe.
if (( ! DRY_RUN )); then
  "$DIR/Bloom.exe" --help | grep -q 'bitdepth open' || { echo "error: $DIR/Bloom.exe --help did not print its usage" >&2; exit 1; }
fi
run powershell -NoProfile -Command "Compress-Archive -Path '$(cygpath -w "$DIR" 2>/dev/null || echo "$DIR")' -DestinationPath '$(cygpath -w "$ZIP" 2>/dev/null || echo "$ZIP")'"
echo "$ZIP"
