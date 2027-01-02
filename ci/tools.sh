#!/usr/bin/env bash
# The pinned tools every bitdepth-audio gate needs beyond ctrl's session
# image (Ubuntu noble, build-essential, clang, pkg-config, python3 with
# venv, git, cargo-nextest; no rustup, no root), baked into
# ctrl:image/stave-ci by ci/image/Dockerfile. The session image's own Rust
# is not used: the gate builds with rust-toolchain.toml's toolchain.
#
#   ci/tools.sh install TOOL...   # into $CI_TOOLS, each version once
#   ci/tools.sh run [--rust VERSION] COMMAND [ARG...]
#   ci/tools.sh runner            # GitHub's actions/runner, once (ci/github-runner.yaml)
#   ci/tools.sh runner --version  # its version, from the same writable copy
#
# `run` executes COMMAND with every installed tool on PATH, the pinned
# toolchain's cargo and rustc first, the ALSA headers and library found
# through pkg-config, VALIDATOR naming Steinberg's validator, REAPER
# the host pass's REAPER and BLOOM_WINDOW_LIBS / BLOOM_EGL_VENDORS what
# Bloom's window needs under Xvfb (when installed);
# `--rust 1.86.0` puts the MSRV toolchain first instead (as
# `cargo +1.86.0` does under rustup).
#
# CI_TOOLS is the tool directory, set by the pipeline: a directory in the
# instance's cache. Each version installs into its own directory,
# atomically, and is never modified afterwards. CI_TOOLS_BAKED, set by the
# stave-ci image (ci/image/), is that image's read-only tool directory,
# built by this script from main's pins: a version found there is used and
# never installed, so a gate installs only a pin its commit changed. Every download is checked against the SHA-256 written here:
# upstream's published checksum (GitHub release digests, Kitware's
# SHA-256.txt, rustup's .sha256, the Ubuntu archive's Packages index at the
# image's snapshot). Both toolchains come from a checksum-pinned
# rustup-init, which verifies each component against the channel
# manifest's SHA-256.
# The two validators are built from source at pinned commits, as ci.yml
# and platforms.yml build them. `runner` starts a writable copy of the
# image's actions/runner with the just-in-time configuration ctrl lent the
# step (ACTIONS_RUNNER_INPUT_JITCONFIG); it takes one job and exits.
set -euo pipefail

TOOLS="${CI_TOOLS:?CI_TOOLS names the tool directory}"
[[ "$(uname -sm)" == "Linux x86_64" ]] ||
  { echo "ci/tools.sh: pinned for x86_64 Linux, not $(uname -sm)" >&2; exit 2; }
TRIPLE=x86_64-unknown-linux-gnu MULTIARCH=x86_64-linux-gnu

UBUNTU=https://snapshot.ubuntu.com/ubuntu/20261117T000000Z/pool/main/a/alsa-lib
ALSA_VERSION=1.2.11-1ubuntu0.3
ALSA_DEBS=(
  "libasound2t64_${ALSA_VERSION}_amd64.deb 5d17bfb5683eb99f1be951fe48e1be5bf3c52391913b6b74a8aecf9b4f5e779f"
  "libasound2-dev_${ALSA_VERSION}_amd64.deb b83795b1ba0e40cfa8363359fd17a06260838d8ae0f315531771a62f7c7e215a"
  "libasound2-data_${ALSA_VERSION}_all.deb 0c26896193480d9dbb055e85e8ddfb9c9f34cf19afee340987cd6311e2886fc1"
)
DENY_VERSION=0.20.2
DENY_SHA=9f12ed4c49936e09b48bf862b595cde2fe64fcbd9d74dfacac6131ca824c8d5f
MACHETE_VERSION=0.9.2
MACHETE_SHA=48200087f54c55aabcd4db4af1e25742b49846c02a1b1bfa134711945b35b2e9
RUSTUP_VERSION=1.29.3
RUSTUP_SHA=b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55
PINNED=$(sed -n 's/^channel = "\([^"]*\)"/\1/p' "$(dirname "$0")/../rust-toolchain.toml")
[[ -n "$PINNED" ]] || { echo "ci/tools.sh: no channel in rust-toolchain.toml" >&2; exit 2; }
MSRV=1.86.0
CMAKE_VERSION=3.31.12
CMAKE_SHA=0dc2e9a6860f06bf10bd8fadc03e35d9eeb4df46e33763a7e480e987758f385c
CLAP_VALIDATOR_TAG=0.4.1
CLAP_VALIDATOR_REV=152b9823e992d782c5c1fd33bca0295478b919aa
VST3SDK_TAG=v3.8.1_build_84
VST3SDK_REV=3cdf9ca5d1f5b1b21e0a86832aa4abe55607bd96
# REAPER for the host pass (ci/host-pass.yaml), and the GTK 3 libraries
# its SWELL needs that the session image lacks (its Xvfb, X11, cairo,
# pango and glib it has), from the same Ubuntu snapshot as ALSA.
REAPER_VERSION=7.86
REAPER_SHA=c2f9d8616bd1dc6175993b82451e1c6e352c6761e7ae6d72400a3f3dfb03bedb
SNAPSHOT=https://snapshot.ubuntu.com/ubuntu/20261117T000000Z/pool/main
GTK_DEBS=(
  "c/cairo/libcairo-gobject2_1.18.0-3build1_amd64.deb f5483cbe43455fc9e9cba7f0e166bd0a731c02db2902ba562719848f72e8c403"
  "c/colord/libcolord2_1.4.7-1build2_amd64.deb ef148eb22d566506302a133516594e455e59307aa0dc9874c15a8618268e3355"
  "libd/libdeflate/libdeflate0_1.19-1build1.1_amd64.deb 8e7dfa9e63a9b5058071b84da48bb2e30dea07de169e80fbc759fe0e68639269"
  "libe/libepoxy/libepoxy0_1.5.10-1build1_amd64.deb e2e754da4e7fb89021476b093cb5ebe9b1859a688fa37739809e529627d39f1f"
  "g/gdk-pixbuf/libgdk-pixbuf-2.0-0_2.42.10+dfsg-3ubuntu3.3_amd64.deb de84e0d777d9c9e39148d8491338e6b8c62bc2d066867266b1643a7a725a86ba"
  "g/gtk+3.0/libgtk-3-0t64_3.24.41-4ubuntu1.3_amd64.deb fd61e308234b12d243160798216d0efcb605d83af185bf3414ac99c2ed5166fc"
  "j/jbigkit/libjbig0_2.1-6.1ubuntu2_amd64.deb 074a760a86213a1286ad60f56394c90885cf45af070626a88c480d90b78c175a"
  "libj/libjpeg-turbo/libjpeg-turbo8_2.1.5-2ubuntu2_amd64.deb f68b5b23bc8a1688fb787d2aed7e2cdf895a73022f6a5025e183162dac4500b2"
  "libj/libjpeg8-empty/libjpeg8_8c-2ubuntu11_amd64.deb 4d6ed682972bddf62af158a06d68a0dda497e421423b7ca92fb450b3d9ceaac9"
  "l/lcms2/liblcms2-2_2.14-2ubuntu0.1_amd64.deb f48368ce55ac35c4723a158c74f2c48f4398570d6f3207874e3a14e1cdada71d"
  "l/lerc/liblerc4_4.0.0+ds-4ubuntu2_amd64.deb f1b9dbfa28c56564f6b544f3757f5f3f4d549ce9962f39e897812c23b0a5d0e7"
  "p/pango1.0/libpangocairo-1.0-0_1.52.1+ds-1build1_amd64.deb 98cf5fc9076c2911fe20dfc1e41cd8f686a2bb5d539b1105fab18105b0db1376"
  "p/pango1.0/libpangoft2-1.0-0_1.52.1+ds-1build1_amd64.deb cc6bc9d86ef5f329edacaa4895232d8a9b8f95c5cbc77c3c460a3f64cecc213d"
  "libw/libwebp/libsharpyuv0_1.3.2-0.4build3_amd64.deb 4e1763494e5b9d34192313aa88e38201fc67b3f13ea96ca268d26401a3002791"
  "t/tiff/libtiff6_4.5.1+git230720-4ubuntu2.5_amd64.deb 564cdf59dda5e1a826c51b5868ee2785fffa26ee5a7bad95bc5e8c8224c931b8"
  "w/wayland/libwayland-client0_1.22.0-2.1build1_amd64.deb 6af0aed41d75149bea22fa468f01eb058ffe3e35ef07ff2f13fb88a90387881d"
  "w/wayland/libwayland-cursor0_1.22.0-2.1build1_amd64.deb 29c20da27e8e37c984cf0518635c11cd0441f4cb6a2919a9f6eee1809171d327"
  "w/wayland/libwayland-egl1_1.22.0-2.1build1_amd64.deb 76cd17d2776428e0a0551b8f8fd954eeb3d39ca8ed2f88a38a5e4ce3ce3b2f16"
  "libw/libwebp/libwebp7_1.3.2-0.4build3_amd64.deb c86f6439f0bbc531f7199794654231f3b29327d6585958511b958795d51c2484"
  "libx/libxcursor/libxcursor1_1.2.1-1build1_amd64.deb 1a4beee621454e42fe0d2f4e1633611126e43d891f0aec28e4a06744f6e9f04d"
  "libx/libxinerama/libxinerama1_1.1.4-3build1_amd64.deb c8c93a3efdbb06e314f41bf48af4ca3652e4a3826bab5b9e00887660e619f239"
)
# Bloom's window under Xvfb for the host pass (its Linux editor step): what
# winit's X11 backend loads (Xcursor, xkbcommon-x11) and wgpu's GL backend
# (EGL: glvnd's loader and Mesa's vendor library, which must be the session
# image's Mesa: libegl-mesa0 pins mesa-libgallium to its own version), from
# the same snapshot. `run` exports BLOOM_WINDOW_LIBS and BLOOM_EGL_VENDORS.
BLOOM_WINDOW_REV=1
BLOOM_WINDOW_DEBS=(
  "libx/libxcursor/libxcursor1_1.2.1-1build1_amd64.deb 1a4beee621454e42fe0d2f4e1633611126e43d891f0aec28e4a06744f6e9f04d"
  "libx/libxkbcommon/libxkbcommon-x11-0_1.6.0-1build1_amd64.deb 3befe840ce612ddfc0998d8610c6eed295726722a78e75cd08520bbd75065a23"
  "libx/libxcb/libxcb-xkb1_1.15-1ubuntu2_amd64.deb 53bc0a58834c981fa8ce5c3ab6195387e5c8a417039d82cc7a8b49724fa53228"
  "w/wayland/libwayland-client0_1.22.0-2.1build1_amd64.deb 6af0aed41d75149bea22fa468f01eb058ffe3e35ef07ff2f13fb88a90387881d"
  "libg/libglvnd/libegl1_1.7.0-1build1_amd64.deb e549f7776216f7bd3b1c216729fb40a97a562e2eb7c563cde632b4931f9a4e57"
  "m/mesa/libegl-mesa0_25.2.8-0ubuntu0.24.04.4_amd64.deb 2b8363cb29868603c827cb569a19373a45bebb29bdca5cd34de42dce2f3c9419"
)
RUNNER_VERSION=2.339.1
RUNNER_SHA=54f810059f43463d2caf9d57fec2fc04fab8f57fd207c6d77be57ff7f07ba11f

# at NAME: where version NAME is: the image's, when it was baked, else CI_TOOLS'.
at() {
  if [[ -n "${CI_TOOLS_BAKED:-}" && -f "$CI_TOOLS_BAKED/$1/.installed" ]]; then
    echo "$CI_TOOLS_BAKED/$1"
  else
    echo "$TOOLS/$1"
  fi
}
ALSA=$(at "alsa-$ALSA_VERSION")
DENY=$(at "cargo-deny-$DENY_VERSION")
MACHETE=$(at "cargo-machete-$MACHETE_VERSION")
RUST=$(at "rust-$PINNED-rustup-$RUSTUP_VERSION")
RUST_MSRV=$(at "rust-$MSRV-rustup-$RUSTUP_VERSION")
CMAKE=$(at "cmake-$CMAKE_VERSION")
CLAP_VALIDATOR=$(at "clap-validator-$CLAP_VALIDATOR_TAG")
VST3SDK=$(at "vst3sdk-$VST3SDK_TAG-cmake-$CMAKE_VERSION")
REAPER=$(at "reaper-$REAPER_VERSION")
BLOOM_WINDOW=$(at "bloom-window-$BLOOM_WINDOW_REV")
RUNNER=$(at "actions-runner-$RUNNER_VERSION")

fetch() { # url sha256 out
  curl -fsSL --retry 3 -o "$3" "$1"
  echo "$2  $3" | sha256sum -c --quiet -
}
# install DIR FUNCTION: run FUNCTION in a temp dir beside DIR, then move it into place.
install() {
  [[ -f "$1/.installed" ]] && return 0
  mkdir -p "$TOOLS"
  local tmp
  tmp=$(mktemp -d "$1.tmp.XXXXXX")
  (cd "$tmp" && "$2")
  touch "$tmp/.installed"
  rm -rf "$1"
  mv "$tmp" "$1"
}

alsa() {
  local deb name sha
  for deb in "${ALSA_DEBS[@]}"; do
    read -r name sha <<<"$deb"
    fetch "$UBUNTU/$name" "$sha" "$name"
    dpkg-deb -x "$name" . && rm "$name"
  done
  # The package's prefix is /usr: point its pkg-config file where it is installed.
  sed -i "s#^prefix=/usr\$#prefix=$ALSA/usr#" "usr/lib/$MULTIARCH/pkgconfig/alsa.pc"
  grep -qx "prefix=$ALSA/usr" "usr/lib/$MULTIARCH/pkgconfig/alsa.pc"
}
cargo_deny() {
  local name="cargo-deny-$DENY_VERSION-x86_64-unknown-linux-musl"
  fetch "https://github.com/EmbarkStudios/cargo-deny/releases/download/$DENY_VERSION/$name.tar.gz" "$DENY_SHA" deny.tgz
  mkdir bin && tar xzf deny.tgz --strip-components=1 -C bin "$name/cargo-deny" && rm deny.tgz
}
cargo_machete() {
  local name="cargo-machete-v$MACHETE_VERSION-x86_64-unknown-linux-musl"
  fetch "https://github.com/bnjbvr/cargo-machete/releases/download/v$MACHETE_VERSION/$name.tar.gz" "$MACHETE_SHA" machete.tgz
  mkdir bin && tar xzf machete.tgz --strip-components=1 -C bin "$name/cargo-machete" && rm machete.tgz
}
# rust VERSION [COMPONENT...]: that toolchain, minimal profile plus COMPONENTs.
rust() {
  local version=$1 components=() targets=()
  shift
  for c in "$@"; do
    if [[ "$c" == --target=* ]]; then targets+=(--target "${c#--target=}")
    else components+=(--component "$c")
    fi
  done
  fetch "https://static.rust-lang.org/rustup/archive/$RUSTUP_VERSION/$TRIPLE/rustup-init" "$RUSTUP_SHA" rustup-init
  chmod +x rustup-init
  RUSTUP_HOME="$PWD/rustup" CARGO_HOME="$PWD/cargo" ./rustup-init -y --no-modify-path \
    --profile minimal --default-toolchain "$version" ${components[@]+"${components[@]}"} ${targets[@]+"${targets[@]}"}
  rm -rf rustup-init rustup/downloads rustup/tmp
  # Run as real binaries: no rustup proxy at run time.
  ln -s "rustup/toolchains/$version-$TRIPLE/bin" bin
  bin/cargo --version
}
rust_pinned() { rust "$PINNED" clippy --target=x86_64-pc-windows-msvc; }
rust_msrv() { rust "$MSRV"; }
cmake_() {
  fetch "https://github.com/Kitware/CMake/releases/download/v$CMAKE_VERSION/cmake-$CMAKE_VERSION-linux-x86_64.tar.gz" "$CMAKE_SHA" cmake.tgz
  tar xzf cmake.tgz --strip-components=1 && rm cmake.tgz
}
clap_validator() {
  [[ -x "$RUST/bin/cargo" ]] || { echo "ci/tools.sh: install rust before clap-validator" >&2; return 2; }
  "$RUST/bin/cargo" install --locked --root "$PWD" --git https://github.com/free-audio/clap-validator.git \
    --rev "$CLAP_VALIDATOR_REV" clap-validator
}
vst3sdk() {
  [[ -x "$CMAKE/bin/cmake" ]] || { echo "ci/tools.sh: install cmake before vst3-validator" >&2; return 2; }
  git clone -q --depth 1 --branch "$VST3SDK_TAG" --recurse-submodules --shallow-submodules \
    https://github.com/steinbergmedia/vst3sdk.git src
  [[ "$(git -C src rev-parse HEAD)" == "$VST3SDK_REV" ]] ||
    { echo "ci/tools.sh: $VST3SDK_TAG is not $VST3SDK_REV" >&2; return 1; }
  "$CMAKE/bin/cmake" -S src -B build -DCMAKE_BUILD_TYPE=Release \
    -DSMTG_ENABLE_VSTGUI_SUPPORT=OFF \
    -DSMTG_ENABLE_VST3_PLUGIN_EXAMPLES=OFF \
    -DSMTG_ENABLE_VST3_HOSTING_EXAMPLES=OFF
  "$CMAKE/bin/cmake" --build build --config Release --target validator -j "$(nproc)"
  mkdir bin && cp build/bin/Release/validator bin/validator
  rm -rf src build
  [[ -x bin/validator ]]
}
# bin/reaper runs REAPER with the GTK libraries beside it, and nothing
# else sees them.
reaper_() {
  fetch "https://www.reaper.fm/files/${REAPER_VERSION%%.*}.x/reaper${REAPER_VERSION//./}_linux_x86_64.tar.xz" \
    "$REAPER_SHA" reaper.txz
  tar xJf reaper.txz && rm reaper.txz
  local deb name sha
  for deb in "${GTK_DEBS[@]}"; do
    read -r name sha <<<"$deb"
    fetch "$SNAPSHOT/$name" "$sha" gtk.deb
    dpkg-deb -x gtk.deb gtk && rm gtk.deb
  done
  mkdir bin
  cat > bin/reaper <<SH
#!/bin/sh
LD_LIBRARY_PATH="$REAPER/gtk/usr/lib/$MULTIARCH\${LD_LIBRARY_PATH:+:\$LD_LIBRARY_PATH}" exec "$REAPER/reaper_linux_x86_64/REAPER/reaper" "\$@"
SH
  chmod +x bin/reaper
}
bloom_window() {
  local deb name sha
  for deb in "${BLOOM_WINDOW_DEBS[@]}"; do
    read -r name sha <<<"$deb"
    fetch "$SNAPSHOT/$name" "$sha" lib.deb
    dpkg-deb -x lib.deb root && rm lib.deb
  done
  [[ -f root/usr/share/glvnd/egl_vendor.d/50_mesa.json ]]
}
actions_runner() {
  fetch "https://github.com/actions/runner/releases/download/v$RUNNER_VERSION/actions-runner-linux-x64-$RUNNER_VERSION.tar.gz" "$RUNNER_SHA" runner.tgz
  tar xzf runner.tgz && rm runner.tgz
  bin/Runner.Listener --version
}

case "${1:-}" in
  install)
    shift
    for tool in "$@"; do
      case "$tool" in
        alsa) install "$ALSA" alsa ;;
        cargo-deny) install "$DENY" cargo_deny ;;
        cargo-machete) install "$MACHETE" cargo_machete ;;
        rust) install "$RUST" rust_pinned ;;
        rust-msrv) install "$RUST_MSRV" rust_msrv ;;
        cmake) install "$CMAKE" cmake_ ;;
        clap-validator) install "$CLAP_VALIDATOR" clap_validator ;;
        vst3-validator) install "$VST3SDK" vst3sdk ;;
        reaper) install "$REAPER" reaper_ ;;
        bloom-window) install "$BLOOM_WINDOW" bloom_window ;;
        actions-runner) install "$RUNNER" actions_runner ;;
        *) echo "ci/tools.sh: unknown tool $tool" >&2; exit 2 ;;
      esac
    done
    ;;
  run)
    shift
    rust_bin="$RUST/bin"
    if [[ "${1:-}" == --rust ]]; then
      case "${2:-}" in
        "$PINNED") ;;
        "$MSRV") rust_bin="$RUST_MSRV/bin" ;;
        *) echo "ci/tools.sh: only Rust $PINNED and $MSRV are installed here" >&2; exit 2 ;;
      esac
      shift 2
    fi
    export PATH="$rust_bin:$DENY/bin:$MACHETE/bin:$CMAKE/bin:$CLAP_VALIDATOR/bin:$PATH"
    export PKG_CONFIG_PATH="$ALSA/usr/lib/$MULTIARCH/pkgconfig"
    export LD_LIBRARY_PATH="$ALSA/usr/lib/$MULTIARCH"
    export ALSA_CONFIG_DIR="$ALSA/usr/share/alsa"
    export VALIDATOR="$VST3SDK/bin/validator"
    export REAPER="$REAPER/bin/reaper"
    export BLOOM_WINDOW_LIBS="$BLOOM_WINDOW/root/usr/lib/$MULTIARCH"
    export BLOOM_EGL_VENDORS="$BLOOM_WINDOW/root/usr/share/glvnd/egl_vendor.d"
    exec "$@"
    ;;
  runner)
    # The runner writes its configuration, logs and _work beside itself, even
    # for --version, and the baked one is read-only to the run user.
    # `runner --version` starts the same copy, prints its version and removes it.
    [[ -f "$RUNNER/.installed" ]] || { echo "ci/tools.sh: install actions-runner first" >&2; exit 2; }
    [[ "${2:-}" == --version || -n "${ACTIONS_RUNNER_INPUT_JITCONFIG:-}" ]] ||
      { echo "ci/tools.sh: no just-in-time configuration (lend: [github-runner])" >&2; exit 2; }
    dir=$(mktemp -d "${TMPDIR:-/tmp}/actions-runner.XXXXXX")
    cp -a "$RUNNER/." "$dir"
    chmod -R u+w "$dir"
    if [[ "${2:-}" == --version ]]; then
      "$dir/bin/Runner.Listener" --version
      rm -rf "$dir"
      exit 0
    fi
    exec "$dir/run.sh"
    ;;
  *) sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//' >&2; exit 2 ;;
esac
