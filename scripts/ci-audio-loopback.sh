#!/usr/bin/env bash
# The Linux audio backend (bitdepth-coreaudio on ALSA) against a sound
# server with no hardware: PulseAudio with a null sink, ALSA's default
# device routed to it, the sink's monitor as the default input. Then the
# loopback self-check (a tone played through the backend must come back
# through its input) and the engine's device tests.
#
# Needs: pulseaudio pulseaudio-utils libasound2-plugins, and the
# workspace's examples built. Touches nothing outside a temp directory
# and stops the server it started. Every step prints what it sees first,
# so a failure in CI reads as a diagnosis.
set -euo pipefail
cd "$(dirname "$0")/.."

work="$(mktemp -d)"
export XDG_RUNTIME_DIR="$work/run" XDG_CONFIG_HOME="$work/config"
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME"
chmod 700 "$XDG_RUNTIME_DIR"
# ALSA's default pcm is the PulseAudio server, for this script only.
cat > "$work/asound.conf" <<'CONF'
pcm.!default { type pulse }
ctl.!default { type pulse }
CONF
export ALSA_CONFIG_PATH="/usr/share/alsa/alsa.conf:$work/asound.conf"

stop() {
  status=$?
  if (( status != 0 )); then
    echo "--- failed ($status): the server's view"
    pactl info || true
    pactl list short sinks || true
    pactl list short sources || true
    pactl list short sink-inputs || true
    pactl list short source-outputs || true
    echo "--- pulseaudio log"
    cat "$work/pulse.log" || true
  fi
  pulseaudio --kill || true
  rm -rf "$work"
}
trap stop EXIT

echo "--- start PulseAudio with a null sink"
pulseaudio -n --daemonize=yes --exit-idle-time=-1 --log-target="file:$work/pulse.log" \
  --load="module-native-protocol-unix" \
  --load="module-null-sink sink_name=loop rate=48000 channels=2"
pactl set-default-sink loop
pactl set-default-source loop.monitor
pactl info
pactl list short sinks
pactl list short sources

echo "--- ALSA's view"
aplay -L || true
arecord -L || true

echo "--- the backend's device list"
cargo run --locked -p bitdepth-coreaudio --example devices

echo "--- loopback: tone out through ALSA, back in from the sink's monitor"
cargo run --locked -p bitdepth-coreaudio --example loopback -- \
  --capture input --seconds 6 --buffer 1024

echo "--- the engine on the device, and what its threads got for realtime priority"
cargo nextest run --locked --profile ci -p bitdepth-engine --run-ignored ignored-only \
  --no-capture -E 'test(/^hardware_host(_realtime)?::/)'

# Last, since it takes the sink away.
echo "--- a device that goes away: the stream gives up the host's stream"
BITDEPTH_TEST_UNPLUG='pactl unload-module module-null-sink' \
  cargo nextest run --locked --profile ci -p bitdepth-engine --run-ignored ignored-only \
  --no-capture -E 'test(=hardware_host::a_lost_device_ends_the_host_stream_while_the_stream_is_still_held)'
