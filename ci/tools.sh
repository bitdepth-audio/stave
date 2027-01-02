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
# through pkg-config, and VALIDATOR naming Steinberg's validator;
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
