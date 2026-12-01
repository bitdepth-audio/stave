#!/usr/bin/env bash
# Build the two optional macOS companions alongside build/Bitdepth.app.
set -euo pipefail
cd "$(dirname "$0")/.."
src=tools/bitdepth-daw/macos
voice="build/Bitdepth Voice.app"
tuner="build/Guitar Tuner.app"
mkdir -p "$voice/Contents/MacOS" "$voice/Contents/Resources" "$tuner/Contents/MacOS"
cp "$src/voice/Info.plist" "$voice/Contents/"
cp "$src/voice/actions.py" "$voice/Contents/Resources/"
xcrun clang -O2 -fobjc-arc -framework Cocoa -framework AVFoundation -framework Speech \
    -framework CoreMedia -framework QuartzCore "$src/voice/Listener.m" -o "$voice/Contents/MacOS/BitdepthVoice"
cp "$src/tuner/Info.plist" "$tuner/Contents/"
xcrun swiftc -O "$src/tuner/main.swift" -o "$tuner/Contents/MacOS/GuitarTuner"
for app in "$voice" "$tuner"; do
    codesign --force --sign - "$app"
    codesign --verify --strict "$app"
done
