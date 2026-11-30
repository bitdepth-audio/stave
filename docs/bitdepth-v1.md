# Bitdepth v1: early access (macOS only)

A tight core sold as early access: record, edit and mix audio and MIDI with
Bitdepth plugins and your hardware, and get finished music out. Everything
in the list below ships solid; anything outside it waits.

## In scope
1. **Engine and I/O** (done):
   - low latency at small buffers
   - delay compensation
   - device switching and recovery
   - connection scan and first-run setup
2. **Tracks:**
   - audio, MIDI (instrument plus effects) and return tracks
   - sends (pre/post)
   - hardware inserts with measured latency
   - solo-in-place
   - automation, including plugin parameters
3. **Recording:**
   - audio takes
   - MIDI recording from controllers (hot-plug)
   - live monitoring
   - print through inserts
4. **Editing:**
   - clips: move, trim, split, duplicate, copy/paste, fades
   - crossfades between overlapping clips
   - piano roll: notes, velocity, quantize
   - undo/redo
5. **Plugins:**
   - VST3, CLAP and AU
   - embedded device dock
   - presets
   - scan cache and a blocklist for plugins that crash or hang on load (safe mode)
6. **Getting music out:**
   - export mixdown and stems (WAV 24/32f)
   - LUFS and true peak
   - bounce in place
   - freeze
7. **Projects:**
   - new, open, Save As, recent, templates
   - atomic saves, backups, autosave, crash recovery
   - audio import (drag and drop, browser) with resampling
8. **Hardware capture:** IR and device capture, plus the Replica player.
9. **Ship:**
   - Developer ID signing and notarization
   - DMG installer
   - early-access licensing
   - auto-update
   - crash reports (opt-in)
   - quick-start guide

## After early access
- out-of-process plugin sandbox
- time-stretch and warping
- comping and take lanes
- group buses, VCAs and sidechain routing
- tempo map
- Windows
