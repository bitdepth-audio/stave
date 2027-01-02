#!/usr/bin/env bash
# Build Bloom's Linux download: build/Bloom-<version>-linux-<arch>.tar.gz,
# holding the folder Bloom-<version>/ with
#
#   bloom                     the release `bitdepth`
#   bloom-mcp                 the MCP server (docs/mcp.md); it starts the
#                             bloom beside it
#   Plugins/                  the Bitdepth plugins (VST3 and CLAP) built
#                             from the stave-plugins checkout --plugins
#                             names (scripts/ship/bitdepth-plugins.sh);
#                             Bloom installs them into ~/.vst3 and ~/.clap
#                             at launch
#   bloom.desktop, bloom.png  the launcher entry and its icon
#   install-launcher.sh       puts that entry in the app launcher
#   LICENSE, README           the GPL; what Bloom needs and how to start it
#
# Build it on the oldest Linux it should run on: the glibc it links
# against is the oldest a customer can have (GitHub's oldest Ubuntu LTS
# runner, .github/workflows/bloom-dist.yml). The README states the glibc
# the built binaries need, read from them. The last line printed is the
# tarball's path.
#
#   scripts/ship/linux-tar.sh --plugins <stave-plugins checkout> [--dry-run]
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
[[ $STAVE_OS == linux ]] || { echo "the Linux download is built on Linux (this is $STAVE_OS)" >&2; exit 2; }

NAME="Bloom-$VERSION"
DIR="$OUT/$NAME"
TAR="build/$NAME-linux-$(vst3_arch).tar.gz"

run cargo build --release --locked -p bitdepth-daw -p bloom-mcp
run rm -rf "$DIR" "$TAR"
run mkdir -p "$DIR"
run cp target/release/bitdepth "$DIR/bloom"
run cp target/release/bloom-mcp "$DIR/bloom-mcp"
run cp tools/bitdepth-daw/LICENSE "$DIR/LICENSE"
run cp tools/bitdepth-daw/assets/bloom-icon.png "$DIR/bloom.png"
scripts/ship/bitdepth-plugins.sh "$PLUGINS" "$DIR/Plugins" "${dry[@]}"

write "$DIR/bloom.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Bloom
GenericName=Digital Audio Workstation
Comment=Make music with Bloom
Exec=bloom
Icon=bloom
Terminal=false
Categories=AudioVideo;Audio;Music;
StartupWMClass=bloom
EOF

write "$DIR/install-launcher.sh" <<'EOF'
#!/bin/sh
# Put Bloom in the app launcher: an entry in ~/.local/share/applications
# that starts the bloom in this folder (run this again if you move it).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
apps=${XDG_DATA_HOME:-$HOME/.local/share}/applications
mkdir -p "$apps"
sed -e "s|^Exec=.*|Exec=\"$here/bloom\"|" -e "s|^Icon=.*|Icon=$here/bloom.png|" \
  "$here/bloom.desktop" > "$apps/bloom.desktop"
command -v update-desktop-database >/dev/null && update-desktop-database "$apps" || true
echo "Bloom is in your app launcher ($apps/bloom.desktop)."
EOF
run chmod +x "$DIR/install-launcher.sh"

# The newest glibc symbol version any shipped binary needs.
GLIBC=unknown
if (( ! DRY_RUN )); then
  GLIBC=$(find "$DIR" -type f \( -name bloom -o -name bloom-mcp -o -name '*.so' -o -name '*.clap' \) -print0 \
    | xargs -0 objdump -T | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -1)
fi
echo "the shipped binaries need glibc $GLIBC or newer" >&2

write "$DIR/README" <<EOF
Bloom $VERSION for Linux ($(vst3_arch))

Start it: run ./bloom in this folder. To have Bloom in your app
launcher, run ./install-launcher.sh once.

Bloom installs the Bitdepth plugins in Plugins/ into ~/.vst3 and ~/.clap,
and their factory presets into ~/.vst3/presets, the first time it starts,
so your other DAWs find them too.

What it needs
- glibc $GLIBC or newer (see yours with: ldd --version).
- Sound: ALSA (libasound2). On PulseAudio or PipeWire, the ALSA plugin
  for it (pipewire-alsa or libasound2-plugins), which desktops install.
- A window: X11 (on a Wayland desktop, through XWayland, which desktops
  install), and a GPU driver with Vulkan or OpenGL (Mesa or your GPU
  vendor's driver). Plugins' own editor windows are X11 windows: to run
  Bloom as a native Wayland window instead, without them, start it with
  BLOOM_WAYLAND=1.
- Open and save dialogs: xdg-desktop-portal (desktops install it).

Not on Linux yet: the menu bar, and automatic updates (download the new
version from the same place).

bloom-mcp lets an AI assistant drive Bloom (see the Bloom docs); it
starts the bloom beside it.
EOF

if (( ! DRY_RUN )); then
  "$DIR/bloom" --help | grep -q 'bitdepth open' || { echo "error: $DIR/bloom --help did not print its usage" >&2; exit 1; }
fi
run tar -C "$OUT" -czf "$TAR" "$NAME"
echo "$TAR"
