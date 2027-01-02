# Bitdepth: quick start

Bitdepth is a recording and mixing studio for macOS, built around Bitdepth
plugins and your own hardware. This is early access: the core is solid,
and more is on the way.

## First launch
1. **Allow the microphone** when macOS asks. Bitdepth needs it to record from
   your audio interface.
2. **Bitdepth opens your default audio device at a 64-sample buffer.** Change
   either in Audio Settings (⌘,).
3. **On first run, Bitdepth detects your connections.** It listens to every
   input and sends a quiet test tone out of each line output. Inputs with
   something plugged in become ports and tracks, and outboard gear patched
   output→input becomes a hardware insert with its latency measured.
   Run Detect Connections again from Audio Settings any time.

## Making music
- **Tracks:**
  - New audio track ⌘T, MIDI track ⇧⌘T, return track ⌥⌘T.
  - Right-click a track header for its colour, Bounce in place, or Freeze.
- **Recording:**
  - Arm a track (its red dot), then press R or the record button.
  - MIDI tracks play from any connected controller, either when armed or
    when selected.
- **Clips:**
  - Drag to move and drag the edges to trim; the top corners set fades.
  - Split ⌘E, duplicate ⌘D, copy and paste ⌘C/⌘V, and crossfade into the
    next clip ⌥⌘F.
- **MIDI:**
  - Double-click a MIDI lane to make a clip, and double-click a clip to open
    the piano roll.
  - In the piano roll, click to add notes and drag to move or resize them.
    The lane underneath sets velocity, and ⌘U quantizes.
- **Plugins:**
  - Add plugins with **+** in a mixer strip's Inserts; Bitdepth plugins are
    listed first.
  - Devices shows the track's plugins docked in the window.
  - Plugin parameters can be automated from the track's lanes.
- **Mixer:**
  - Sends to returns, pre or post fader.
  - Solo-in-place keeps returns audible.
  - Automation records on any control while Automation Arm is on.
- **Import:** drop audio files from Finder onto a track (WAV, AIFF, FLAC, MP3,
  M4A), or use the Browser (⌥⌘B).

## Your hardware
- **Hardware inserts:** a return track can run through outboard gear. Bitdepth
  measures the round trip and compensates for it.
- **Capture Hardware (⇧⌘K):**
  - Capture an impulse response (a mic'd cab, a reverb, a room), or capture
    a device (an amp, preamp or pedal) and train a model of it.
  - Load captures and models in **Replica**.

## Getting music out
- **Export (⇧⌘R):**
  - The mixdown and/or stems, as 24-bit or 32-bit float WAV.
  - Stems are pre-master and share a start and length. The Master option affects Main only; a JSON sidecar records tempo, meter, format, frame count and routing.
  - Optional −1 dBTP normalizing.
  - Loudness (LUFS) and true peak are shown when it finishes.
- **MIDI file export (Export MIDI…):** writes a type-1 Standard MIDI File with every MIDI track, the tempo, time signature and clip controller events. Per-note tuning and expression are omitted and reported.
- **DAWproject (File › Import DAWproject… / Export DAWproject…):** opens and saves `.dawproject`, the open interchange format of Bitwig Studio, Studio One and others. Tracks, groups, returns and sends, the mixer, audio and MIDI clips with fades, notes and their expression, tempo and meter, volume/pan/send and plugin parameter automation (by the plugin’s own parameter id) and VST3/CLAP/AU plugins with their state come across. An import opens as a new project. Anything that does not map is listed, never dropped: `Import report.txt` in the imported project, or `NAME report.txt` beside an export.
- **Bounce in place (⌘B) and Freeze (⇧⌘F)** turn heavy tracks into audio to save CPU.

## Projects
- **Project commands:** New ⌘N (from templates), Open ⌘O, Save ⌘S, Save As ⇧⌘S.
- **Collect and Save As…:** makes a portable copy with referenced audio, Replica models and impulse responses. Missing external files are listed in the result.
- **Backups:** every save keeps a backup in the project's `Backup` folder.
- **Crash recovery:** unsaved work is journalled continuously. After a crash,
  Bitdepth offers to recover it.
- **Plugin safe mode:** a plugin that crashes Bitdepth while loading is turned
  off at the next launch. Click it in the mixer's Inserts to try it again.

## Feedback
- **After a crash,** the next launch offers a crash report you can send us.
- **Updates** arrive inside the app.
