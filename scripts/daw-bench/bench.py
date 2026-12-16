#!/usr/bin/env python3
"""Repeatable head-to-head DAW performance benchmark: Ableton Live 12 Suite vs Bloom.

Compares identical workloads across all dimensions on macOS:
  - midi5:      5 independent MIDI channels with identical polyphonic MIDI -> MIDI plugin (Serum 2 VST3)
  - audio5:     5 independent Audio channels with identical stereo WAV -> Audio plugin (Serum 2 FX VST3)
  - combined10: 5 MIDI channels + 5 Audio channels (10 independent channels, 10 plugin instances)

Measures both DAWs with the exact same kernel-level macOS Mach/libproc profiler
(total CPU%, RT audio threads CPU%, hottest single RT thread CPU%, main/UI thread CPU%,
idle CPU%, physical memory footprint, RSS, thread count, context switches/s, wakeups/s,
project load time), plus Bloom's internal CoreAudio callback utilization (/api/perf).
At the end, verdict.py gives every dimension's direction against the run before.
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import live_transport  # noqa: E402


SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.abspath(os.path.join(SCRIPT_DIR, "..", ".."))
WORK_DIR = os.path.join(SCRIPT_DIR, "work")
RESULTS_DIR = os.path.join(SCRIPT_DIR, "results")
PROFILER_BIN = os.path.join(SCRIPT_DIR, "mac_profiler")
BLOOM_BIN = os.path.join(REPO_ROOT, "target", "release", "bitdepth")

ABLETON_APP = "/Applications/Ableton Live 12 Suite.app"


def ableton_prefs_dir() -> str:
    """The preferences folder of the installed Live: `Live <version>`, read from the app."""
    r = subprocess.run(
        ["defaults", "read", os.path.join(ABLETON_APP, "Contents", "Info"), "CFBundleShortVersionString"],
        capture_output=True, text=True, check=False,
    )
    version = r.stdout.split()[0] if r.stdout.split() else "unknown"
    return os.path.expanduser(f"~/Library/Preferences/Ableton/Live {version}")


ABLETON_PREFS_DIR = ableton_prefs_dir()
ABLETON_PREFS_CFG = os.path.join(ABLETON_PREFS_DIR, "Preferences.cfg")
ABLETON_LOG = os.path.join(ABLETON_PREFS_DIR, "Log.txt")
ABLETON_PROC = "/Ableton Live 12 Suite.app/Contents/MacOS/Live"

DEFAULT_MIDI_PLUGIN = "Serum 2"
DEFAULT_MIDI_UID = "56534558667350736572756d20320000"
DEFAULT_AUDIO_PLUGIN = "Serum 2 FX"
DEFAULT_AUDIO_UID = "56534558667351736572756d20322066"
DEFAULT_VST3_BUNDLE = "/Library/Audio/Plug-Ins/VST3/Serum2.vst3"


def log(msg: str) -> None:
    ts = datetime.datetime.now().strftime("%H:%M:%S")
    print(f"[{ts}] {msg}", flush=True)


def run_cmd(cmd: list[str], check: bool = True, capture: bool = True) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, check=check, capture_output=capture, text=True)


def get_system_mute() -> bool:
    try:
        r = run_cmd(["osascript", "-e", "output muted of (get volume settings)"], check=False)
        return r.stdout.strip().lower() == "true"
    except Exception:
        return False


def set_system_mute(muted: bool) -> None:
    flag = "with output muted" if muted else "without output muted"
    run_cmd(["osascript", "-e", f"set volume {flag}"], check=False)


def get_output_volume() -> int | None:
    r = run_cmd(["osascript", "-e", "output volume of (get volume settings)"], check=False)
    return int(r.stdout.strip()) if r.stdout.strip().isdigit() else None


def set_output_volume(volume: int) -> None:
    run_cmd(["osascript", "-e", f"set volume output volume {volume}"], check=False)


def exit_on_signal(signum, _frame) -> None:
    """A terminated bench unwinds like a failed one, so the mute, volume and Live's preferences are put back."""
    raise SystemExit(f"stopped by signal {signum}")


def ensure_tools_and_assets(sample_rate: int, args: argparse.Namespace) -> dict:
    if not os.path.exists(PROFILER_BIN):
        log("Compiling mac_profiler...")
        run_cmd(["clang", "-O2", "-Wall", "-Wextra", "-o", PROFILER_BIN, os.path.join(SCRIPT_DIR, "mac_profiler.c")])

    assets_dir = os.path.join(WORK_DIR, "assets")
    r = run_cmd([sys.executable, os.path.join(SCRIPT_DIR, "assets.py"), "--out-dir", assets_dir, "--sample-rate", str(sample_rate)])
    assets = json.loads(r.stdout)

    if not args.ableton:
        return assets

    ableton_dir = os.path.join(WORK_DIR, "ableton")
    os.makedirs(ableton_dir, exist_ok=True)
    als_files = {}
    for scene in args.scenes:
        out_als = os.path.join(ableton_dir, f"{scene}_{args.midi_channels}m_{args.audio_channels}a_{sample_rate}.als")
        run_cmd([
            sys.executable, os.path.join(SCRIPT_DIR, "ableton_project.py"),
            "--out", out_als,
            "--scene", scene,
            "--wav", assets["wav"],
            "--midi-json", assets["midi_json"],
            "--midi-plugin-name", args.midi_plugin,
            "--midi-plugin-uid", args.midi_uid,
            "--audio-plugin-name", args.audio_plugin,
            "--audio-plugin-uid", args.audio_uid,
            "--midi-tracks", str(args.midi_channels),
            "--audio-tracks", str(args.audio_channels),
        ])
        als_files[scene] = out_als

    assets["als_files"] = als_files
    return assets


def profile_pid(pid: int, duration_s: float, interval_ms: int = 250) -> dict:
    r = run_cmd([PROFILER_BIN, str(pid), f"{duration_s:.2f}", str(interval_ms)])
    return json.loads(r.stdout)


def settle(pid: int, between=lambda: None) -> None:
    """The load is over once a second of the process's CPU is under 80% (at most 15 s): the same rule for every DAW."""
    deadline = time.monotonic() + 15.0
    while time.monotonic() < deadline:
        between()
        if profile_pid(pid, 1.0, 250)["cpu_mean_pct"] < 80.0:
            return


def find_pid_by_name(substr: str) -> int | None:
    r = run_cmd(["ps", "-ax", "-o", "pid=,comm="], check=False)
    for line in r.stdout.splitlines():
        line = line.strip()
        if not line:
            continue
        parts = line.split(None, 1)
        if len(parts) == 2 and substr in parts[1]:
            return int(parts[0])
    return None


def kill_ableton() -> None:
    # Try graceful quit first, then SIGTERM/SIGKILL
    run_cmd(["osascript", "-e", 'with timeout of 10 seconds', "-e", 'tell application "Ableton Live 12 Suite" to quit saving no', "-e", "end timeout"], check=False)
    for _ in range(60):
        pid = find_pid_by_name("/Ableton Live 12 Suite.app/Contents/MacOS/Live")
        if pid is None:
            return
        time.sleep(0.25)
    pid = find_pid_by_name("/Ableton Live 12 Suite.app/Contents/MacOS/Live")
    if pid is not None:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        time.sleep(0.5)


def patch_ableton_prefs(sample_rate: int, buffer_frames: int) -> None:
    """Patch all CoreAudioDevice Output Buffer Size slots and Sample Rate in Ableton Preferences.cfg."""
    with open(ABLETON_PREFS_CFG, "rb") as f:
        data = bytearray(f.read())

    # 1. Patch every CoreAudioDevice\xXX\x00\x00\x00 buffer size float32 slot in the device list
    patched_bufs = 0
    pos = 0
    tag = b"\x0fCoreAudioDevice"
    while True:
        idx = data.find(tag, pos)
        if idx < 0:
            break
        buf_offset = idx + len(tag) + 4  # 1-byte device index + 3 zero bytes
        if buf_offset + 4 <= len(data):
            val = struct.unpack_from("<f", data, buf_offset)[0]
            if val in (32.0, 64.0, 128.0, 256.0, 512.0, 1024.0, 2048.0, 4096.0):
                struct.pack_into("<f", data, buf_offset, float(buffer_frames))
                patched_bufs += 1
        pos = idx + len(tag)

    # 2. Patch Sample Rate (the last float32 holding a known rate: one occurrence, in the file's last part)
    sr_patched = False
    for known_sr in (44100.0, 48000.0, 88200.0, 96000.0):
        pat = struct.pack("<f", known_sr)
        p = data.rfind(pat, max(0, len(data) - 16384))
        if p >= 0:
            struct.pack_into("<f", data, p, float(sample_rate))
            sr_patched = True
            break
    if patched_bufs == 0 or not sr_patched:
        raise RuntimeError(f"Failed to patch Ableton Preferences.cfg (bufs={patched_bufs}, sr={sr_patched})")

    with open(ABLETON_PREFS_CFG, "wb") as f:
        f.write(data)
    log(f"Patched Ableton prefs: {patched_bufs} CoreAudioDevice slots -> {buffer_frames} fr, sample_rate -> {sample_rate} Hz")


def read_ableton_log_tail(since: datetime.datetime) -> str:
    """The log of the Live session started at or after `since` (empty until it writes its first line).

    Found by its start line, not by a byte offset: Live trims Log.txt when it starts.
    """
    if not os.path.exists(ABLETON_LOG):
        return ""
    with open(ABLETON_LOG, "rb") as f:
        text = f.read().decode("utf-8", errors="replace")
    i = text.rfind("info: Started: Live")
    if i < 0:
        return ""
    line_start = text.rfind("\n", 0, i) + 1
    try:
        started = datetime.datetime.fromisoformat(text[line_start:i].strip().rstrip(":"))
    except ValueError:
        return ""
    return text[line_start:] if started >= since else ""


def parse_ableton_audio_settings(log_text: str) -> dict:
    info = {}
    for line in log_text.splitlines():
        if "Audio In Out: Sample Rate:" in line:
            try:
                info["sample_rate"] = int(line.split(":")[-1].strip())
            except ValueError:
                pass
        elif "Audio In Out: Output Buffer Size:" in line:
            try:
                info["buffer_frames"] = int(line.split(":")[-1].strip().split()[0])
            except ValueError:
                pass
        elif "Audio In Out: Output Device:" in line:
            info["output_device"] = line.split("Output Device:")[-1].strip()
    return info


def run_ableton_bench(als_path: str, sample_rate: int, buffer_frames: int, idle_s: float, warmup_s: float, play_s: float, expected_plugins: int, patch_prefs: bool, device: str) -> dict:
    reports = live_transport.Reports()
    try:
        return measure_ableton(reports, als_path, sample_rate, buffer_frames, idle_s, warmup_s, play_s, expected_plugins, patch_prefs, device)
    finally:
        reports.close()


def measure_ableton(reports, als_path: str, sample_rate: int, buffer_frames: int, idle_s: float, warmup_s: float, play_s: float, expected_plugins: int, patch_prefs: bool, device: str) -> dict:
    # Only a Live this bench started is ever quit, and a pending crash recovery is the
    # owner's unsaved work: both stop the run instead of being cleared away.
    if find_pid_by_name(ABLETON_PROC) is not None:
        raise RuntimeError("Ableton Live is already running: quit it by hand, the bench will not")
    if os.path.exists(os.path.join(ABLETON_PREFS_DIR, "CrashRecoveryInfo.cfg")):
        raise RuntimeError(f"Ableton has a crash recovery pending in {ABLETON_PREFS_DIR}: resolve it by hand")

    if patch_prefs:
        patch_ableton_prefs(sample_rate, buffer_frames)
    log_start = datetime.datetime.now().replace(microsecond=0)
    load_avg = os.getloadavg()[0]

    log(f"Launching Ableton Live 12 ({os.path.basename(als_path)}, {buffer_frames} fr @ {sample_rate} Hz, {expected_plugins} plugins)...")
    t0 = time.monotonic()
    run_cmd(["open", "-a", ABLETON_APP, als_path])

    # Wait for Live PID, audio engine start, AND all expected VST3 plugins restored. A dialog cannot be
    # answered from here (no UI scripting): one that holds Live up shows as this timing out.
    pid = None
    audio_info = {}
    deadline = t0 + 120.0
    next_note = t0 + 10.0
    tail = ""
    while time.monotonic() < deadline:
        if pid is None:
            pid = find_pid_by_name(ABLETON_PROC)
        tail = read_ableton_log_tail(log_start)
        if "Failed to load command-line document" in tail or "is corrupt and cannot be loaded" in tail:
            kill_ableton()
            raise RuntimeError(f"Ableton failed to load {als_path}! Check {ABLETON_LOG}")
        audio_info = parse_ableton_audio_settings(tail)
        restored = tail.count("VST3: Restored:")
        if pid is not None and "buffer_frames" in audio_info and restored >= expected_plugins and "Loading command-line document: done." in tail:
            break
        if time.monotonic() > next_note:
            next_note += 10.0
            log(f"  waiting for Live: pid={pid}, audio={audio_info}, {restored}/{expected_plugins} plugins, document {'loaded' if 'Loading command-line document: done.' in tail else 'not loaded'}")
        time.sleep(0.2)
    load_s = time.monotonic() - t0

    if pid is None:
        raise RuntimeError("Ableton Live 12 failed to launch")
    if tail.count("VST3: Restored:") < expected_plugins or "Loading command-line document: done." not in tail:
        kill_ableton()
        raise RuntimeError(f"Ableton did not finish loading in 120 s ({tail.count('VST3: Restored:')}/{expected_plugins} plugins): a dialog may be holding it")
    in_force = (audio_info.get("sample_rate"), audio_info.get("buffer_frames"))
    if device and not audio_info.get("output_device", "").startswith(device):
        kill_ableton()
        raise RuntimeError(f"Ableton plays to {audio_info.get('output_device')!r}, not {device!r}: not the same device")
    if in_force != (sample_rate, buffer_frames):
        kill_ableton()
        raise RuntimeError(f"Ableton runs at {in_force}, not the asked {(sample_rate, buffer_frames)}: not the same workload")
    log(f"  Ableton loaded the set in {load_s:.2f}s (pid={pid}, audio={audio_info})")

    # Live goes on initialising after the set is loaded (Max, the browser): idle is measured once that is over.
    while "Finish building application" not in read_ableton_log_tail(log_start):
        if time.monotonic() > deadline:
            kill_ableton()
            raise RuntimeError("Ableton did not finish starting in 120 s")
        time.sleep(0.2)
    settle(pid)

    # 1. Measure Idle (stopped)
    log(f"  Measuring Ableton idle ({idle_s:.0f}s)...")
    idle_stats = profile_pid(pid, idle_s, 250)

    # 2. Play through the set's transport device, which reports back the transport state and the main
    # track's level: Live plays only once it says so, and the run counts only if the main track sounded.
    log(f"  Starting Ableton playback (warmup {warmup_s:.0f}s + measure {play_s:.0f}s)...")
    for _ in range(40):
        live_transport.send("/play")
        time.sleep(0.5)
        reports.drain()
        if reports.playing:
            break
    if not reports.playing:
        kill_ableton()
        raise RuntimeError("Ableton never reported playing after /play")
    time.sleep(warmup_s)
    reports.reset_peak()
    play_stats = profile_pid(pid, play_s, 250)
    reports.drain()
    if not reports.playing or reports.peak <= 0.0:
        kill_ableton()
        raise RuntimeError(f"Ableton was not playing and sounding through the measurement (playing={reports.playing}, main peak {reports.peak})")
    meters = {"main": reports.peak}

    live_transport.send("/stop")
    time.sleep(0.3)
    kill_ableton()
    time.sleep(1.0)  # let CoreAudio release the device cleanly

    return {
        "daw": "ableton",
        "load_avg_1m": load_avg,
        "meters": meters,
        "load_s": round(load_s, 2),
        "audio": audio_info,
        "idle": idle_stats,
        "play": play_stats,
    }


def http_req(base: str, method: str, path: str) -> dict | list | str:
    req = urllib.request.Request(base + path, method=method)
    with urllib.request.urlopen(req, timeout=30) as resp:
        raw = resp.read().decode("utf-8", errors="replace")
        try:
            return json.loads(raw)
        except json.JSONDecodeError:
            return raw


def wait_bloom_ready(base: str, timeout_s: float = 30.0) -> dict:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        try:
            st = http_req(base, "GET", "/api/state")
            if isinstance(st, dict) and not st.get("busy", True):
                dev = st.get("device", {})
                if dev.get("sample_rate", 0) > 0 and dev.get("buffer_frames", 0) > 0:
                    return st
        except Exception:
            pass
        time.sleep(0.2)
    raise RuntimeError("Bloom API/audio device did not become ready in time")


def wait_bloom_not_busy(base: str, timeout_s: float = 60.0) -> dict:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        st = http_req(base, "GET", "/api/state")
        if isinstance(st, dict) and not st.get("busy", False):
            return st
        time.sleep(0.15)
    raise RuntimeError("Bloom remained busy past timeout")


def resolve_bloom_plugin_id(base: str, plugin_name: str, prefer_format: str = "Vst3") -> str:
    plugins = http_req(base, "GET", "/api/plugins")
    if not any(plugin_name.lower() in p.get("name", "").lower() for p in plugins):
        http_req(base, "POST", "/api/scan")
        deadline = time.monotonic() + 120.0
        while time.monotonic() < deadline:
            time.sleep(1.0)
            plugins = http_req(base, "GET", "/api/plugins")
            if any(plugin_name.lower() in p.get("name", "").lower() for p in plugins):
                break
    matches = [p for p in plugins if p.get("name", "").lower() == plugin_name.lower()]
    if not matches:
        matches = [p for p in plugins if plugin_name.lower() in p.get("name", "").lower()]
    if not matches:
        raise RuntimeError(f"Plugin {plugin_name!r} not found in Bloom catalog")
    # Prefer requested format (Vst3)
    matches.sort(key=lambda p: (p.get("format", "").lower() != prefer_format.lower(), len(p.get("name", ""))))
    return matches[0]["id"]


def meters_while_playing(base: str, tracks: int) -> dict:
    """The main meter's peak over a second of `/api/meters` (linear), and how many tracks showed signal."""
    main, sounding = 0.0, set()
    for _ in range(10):
        m = http_req(base, "GET", "/api/meters")
        main = max(main, float(m.get("main", 0.0)))
        sounding |= {k for k, v in m.get("tracks", {}).items() if v > 0.0}
        time.sleep(0.1)
    if main <= 0.0 or len(sounding) != tracks:
        raise RuntimeError(f"not making sound: main meter {main}, {len(sounding)} of {tracks} tracks with signal")
    return {"main": main, "tracks_sounding": len(sounding)}


def new_track_id(base: str, known: set[int]) -> int:
    """The id of the track just made: the one `known` does not hold yet (tracks are not listed in order of making)."""
    st = wait_bloom_not_busy(base)
    (tid,) = {t["id"] for t in st["tracks"]} - known
    known.add(tid)
    return tid


def wait_for_quiet(max_load: float, deadline: float) -> None:
    """Block until the machine's 1-minute load is under `max_load`: a busy machine is not measured."""
    while os.getloadavg()[0] >= max_load:
        if time.monotonic() > deadline:
            raise RuntimeError(f"machine load stayed at or above {max_load} (now {os.getloadavg()[0]:.1f})")
        time.sleep(10.0)


def launch_bloom(bloom_bin: str, port: int, buffer_frames: int, profile_dir: str, project_dir: str, headless: bool) -> subprocess.Popen:
    cmd = [
        bloom_bin, "open",
        "--buffer", str(buffer_frames),
        "--port", str(port),
        "--profile", profile_dir,
        "--project", project_dir,
    ]
    if headless:
        cmd.append("--headless")
    return subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def stop_bloom(proc: subprocess.Popen) -> None:
    proc.terminate()
    try:
        proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()


def scene_counts(scene: str, midi_tracks_n: int, audio_tracks_n: int) -> tuple[int, int]:
    return (
        midi_tracks_n if scene in ("midi5", "combined10") else 0,
        audio_tracks_n if scene in ("audio5", "combined10") else 0,
    )


def build_bloom_project(
    label: str, bloom_bin: str, port: int, scene: str, assets: dict, buffer_frames: int,
    midi_plugin_name: str, audio_plugin_name: str, n_midi: int, n_audio: int, root: str,
) -> tuple[str, str]:
    """Make the scene as a saved Bloom project (as the Live set is a saved .als) through Bloom's API.

    Returns (profile folder, project folder). The profile keeps the plugin catalog, as Live keeps its
    plugin database, so a measured launch opens the project the way a user opens a set.
    """
    profile_dir = os.path.join(root, f"{label}-{scene}-profile")
    project_dir = os.path.join(root, f"{label}-{scene}-project")
    os.makedirs(profile_dir, exist_ok=True)
    base = f"http://127.0.0.1:{port}"
    log(f"Making the {scene} project for {label} ...")
    proc = launch_bloom(bloom_bin, port, buffer_frames, profile_dir, project_dir, headless=True)
    try:
        st = wait_bloom_ready(base, 60.0)
        # Bare main, as in the Live set: no default tracks or returns, no limiter, no metronome.
        for tr in st.get("tracks", []):
            http_req(base, "POST", f"/api/delete?track={tr['id']}")
        http_req(base, "POST", "/api/mixer?track=main&limiter=off&volume=0")
        http_req(base, "POST", "/api/transport?bpm=120&num=4&den=4&loop=on&loop_start=0&loop_len=32&metronome=off")

        with open(assets["midi_json"]) as f:
            midi_data = json.load(f)
        notes_param = ",".join(
            f"{n['start']:.4f}:{n['duration']:.4f}:{n['pitch']}:{n['velocity']/127.0:.3f}"
            for n in midi_data["notes"]
        )
        known: set[int] = set()
        midi_pid = resolve_bloom_plugin_id(base, midi_plugin_name, "Vst3") if n_midi else ""
        audio_pid = resolve_bloom_plugin_id(base, audio_plugin_name, "Vst3") if n_audio else ""
        for i in range(n_midi):
            http_req(base, "POST", "/api/track?kind=midi")
            tid = new_track_id(base, known)
            http_req(base, "POST", f"/api/rename?track={tid}&name={urllib.parse.quote(f'MIDI {i+1}')}")
            http_req(base, "POST", f"/api/midi?track={tid}&start=0&beats=32&notes={urllib.parse.quote(notes_param)}")
            http_req(base, "POST", f"/api/plugin?track={tid}&add={urllib.parse.quote(midi_pid)}")
            wait_bloom_not_busy(base)
        wav_q = urllib.parse.quote(assets["wav"])
        for i in range(n_audio):
            http_req(base, "POST", "/api/track?kind=audio")
            tid = new_track_id(base, known)
            http_req(base, "POST", f"/api/rename?track={tid}&name={urllib.parse.quote(f'Audio {i+1}')}")
            http_req(base, "POST", f"/api/import?track={tid}&file={wav_q}&beat=0")
            wait_bloom_not_busy(base)
            http_req(base, "POST", f"/api/plugin?track={tid}&add={urllib.parse.quote(audio_pid)}")
            wait_bloom_not_busy(base)
        wait_bloom_not_busy(base)
        http_req(base, "POST", "/api/project/save")
        wait_bloom_not_busy(base)
    finally:
        stop_bloom(proc)
    return profile_dir, project_dir


def run_bloom_bench(
    scene: str,
    headless: bool,
    label: str,
    bloom_bin: str,
    port: int,
    sample_rate: int,
    buffer_frames: int,
    idle_s: float,
    warmup_s: float,
    play_s: float,
    profile_dir: str,
    project_dir: str,
    n_midi: int,
    n_audio: int,
    device: str,
) -> dict:
    """Open the saved scene project in Bloom and measure it as Live is measured."""
    mode_name = f"{label}-headless" if headless else f"{label}-gui"
    base = f"http://127.0.0.1:{port}"
    load_avg = os.getloadavg()[0]
    log(f"Launching {mode_name} ({scene}, {buffer_frames} fr, machine load {load_avg:.1f})...")
    t0 = time.monotonic()
    proc = launch_bloom(bloom_bin, port, buffer_frames, profile_dir, project_dir, headless)
    try:
        st = wait_bloom_ready(base, 120.0)
        deadline = time.monotonic() + 120.0
        while True:
            st = wait_bloom_not_busy(base)
            plugins_loaded = sum(len(t.get("inserts", [])) for t in st.get("tracks", []))
            if len(st.get("tracks", [])) == n_midi + n_audio and plugins_loaded == n_midi + n_audio:
                break
            if time.monotonic() > deadline:
                raise RuntimeError(f"{mode_name} holds {len(st.get('tracks', []))} tracks and {plugins_loaded} plugins, not {n_midi + n_audio} of each")
            time.sleep(0.1)
        load_s = time.monotonic() - t0
        settle(proc.pid)
        dev = st.get("device", {})
        audio_info = {
            "sample_rate": int(round(dev.get("sample_rate", 0))),
            "buffer_frames": int(dev.get("buffer_frames", 0)),
            "output_device": dev.get("output", ""),
        }
        log(f"  {mode_name} loaded the project in {load_s:.2f}s (pid={proc.pid}, audio={audio_info})")
        in_force = (audio_info["sample_rate"], audio_info["buffer_frames"])
        if device and not audio_info["output_device"].startswith(device):
            raise RuntimeError(f"{mode_name} plays to {audio_info['output_device']!r}, not {device!r}: not the same device")
        if in_force != (sample_rate, buffer_frames):
            raise RuntimeError(f"{mode_name} runs at {in_force}, not the asked {(sample_rate, buffer_frames)}: not the same workload")

        # 1. Idle (stopped), after the same settle Live gets.
        http_req(base, "POST", "/api/perf")
        log(f"  Measuring {mode_name} idle ({idle_s:.0f}s)...")
        idle_stats = profile_pid(proc.pid, idle_s, 250)
        idle_perf = http_req(base, "GET", "/api/perf")

        # 2. Playing.
        log(f"  Starting {mode_name} playback (warmup {warmup_s:.0f}s + measure {play_s:.0f}s)...")
        http_req(base, "POST", "/api/start?beat=0")
        http_req(base, "POST", "/api/play")
        time.sleep(warmup_s)
        http_req(base, "POST", "/api/perf")
        pos0 = http_req(base, "GET", "/api/state").get("position")
        play_stats = profile_pid(proc.pid, play_s, 250)
        play_perf = http_req(base, "GET", "/api/perf")
        after = http_req(base, "GET", "/api/state")
        meters = meters_while_playing(base, n_midi + n_audio)
        if after.get("busy") != "playing" or after.get("position") == pos0:
            raise RuntimeError(f"{mode_name} was not playing through the measurement (busy={after.get('busy')!r}, position {pos0} -> {after.get('position')})")
        http_req(base, "POST", "/api/stop")
        return {
            "daw": mode_name,
            "load_avg_1m": load_avg,
            "meters": meters,
            "error": after.get("error"),
            "load_s": round(load_s, 2),
            "audio": audio_info,
            "idle": idle_stats,
            "idle_perf": idle_perf,
            "play": play_stats,
            "play_perf": play_perf,
        }
    finally:
        stop_bloom(proc)


METRICS = [
    ("Play total CPU mean %", ["play", "cpu_mean_pct"]),
    ("Play total CPU p95 %", ["play", "cpu_p95_pct"]),
    ("Play total CPU max %", ["play", "cpu_max_pct"]),
    ("RT threads CPU %", ["play", "rt_audio_cpu_pct"]),
    ("RT hottest thread %", ["play", "rt_max_thread_pct"]),
    ("Main/UI thread CPU %", ["play", "main_ui_cpu_pct"]),
    ("Idle (stopped) CPU %", ["idle", "cpu_mean_pct"]),
    ("Idle main/UI CPU %", ["idle", "main_ui_cpu_pct"]),
    ("Idle RT threads CPU %", ["idle", "rt_audio_cpu_pct"]),
    ("Idle wake-ups /s", ["idle", "interrupt_wkups_per_sec"]),
    ("Memory footprint MB", ["play", "phys_footprint_mb"]),
    ("RSS MB", ["play", "rss_mb"]),
    ("Threads", ["play", "thread_count"]),
    ("Context switches /s", ["play", "csw_per_sec"]),
    ("Wake-ups /s", ["play", "interrupt_wkups_per_sec"]),
    ("Load time s", ["load_s"]),
    ("Callback mean % (own)", ["play_perf", "mean"]),
    ("Callback p99.9 % (own)", ["play_perf", "p999"]),
    ("Callback max % (own)", ["play_perf", "max"]),
    ("Late blocks (own)", ["play_perf", "late_blocks"]),
    ("Main peak, linear (Bloom: main meter; Live: left channel at the main track's end)", ["meters", "main"]),
    ("Machine load at start", ["load_avg_1m"]),
]


def metric(run: dict, path: list[str]) -> float | None:
    cur = run
    for k in path:
        if not isinstance(cur, dict) or k not in cur:
            return None
        cur = cur[k]
    if not isinstance(cur, (int, float)):
        return None
    return float(cur) * (100.0 if path[0] == "play_perf" and path[1] != "late_blocks" else 1.0)


def median_spread(vals: list[float]) -> tuple[float, float, float]:
    v = sorted(vals)
    n = len(v)
    med = v[n // 2] if n % 2 else (v[n // 2 - 1] + v[n // 2]) / 2.0
    return med, v[0], v[-1]


def print_comparison_table(results: dict) -> None:
    """Per scene and buffer: each DAW's median over the rounds with its [min..max]."""
    for entry in results["runs"].values():
        daws = entry["daws"]
        print(f"\n### {entry['scene']} | {entry['buffer_frames']} frames @ {results['sample_rate']} Hz | {results['rounds']} rounds, median [min..max]")
        print("| metric | " + " | ".join(daws) + " |")
        print("|---|" + "---|" * len(daws))
        for label, path in METRICS:
            cells = []
            for rounds in daws.values():
                vals = [m for m in (metric(r, path) for r in rounds) if m is not None]
                if not vals:
                    cells.append("-")
                    continue
                med, lo, hi = median_spread(vals)
                cells.append(f"{med:.2f} [{lo:.2f}..{hi:.2f}]")
            print(f"| {label} | " + " | ".join(cells) + " |")


def main() -> None:
    ap = argparse.ArgumentParser(description="Ableton Live 12 vs Bloom repeatable performance benchmark")
    ap.add_argument("--buffers", type=int, nargs="+", default=[128, 64])
    ap.add_argument("--scenes", choices=["midi5", "audio5", "combined10"], nargs="+", default=["midi5", "audio5", "combined10"])
    ap.add_argument("--ableton", action="store_true", help="Measure Ableton Live too")
    ap.add_argument("--ableton-patch-prefs", action="store_true",
                    help="Let the bench write the buffer size and sample rate into Live's Preferences.cfg (restored after); "
                         "without it Live must already be set to them")
    ap.add_argument("--bloom", action="append", default=[], metavar="LABEL=PATH",
                    help="A Bloom build to measure (repeatable); default bloom=target/release/bitdepth")
    ap.add_argument("--modes", choices=["gui", "headless"], nargs="+", default=["gui", "headless"])
    ap.add_argument("--bloom-port", type=int, default=7359)
    ap.add_argument("--max-load", type=float, default=3.0, help="Each run waits for the 1-minute load to be under this")
    ap.add_argument("--load-wait-minutes", type=float, default=60.0, help="How long the whole bench may wait for that, in all")
    ap.add_argument("--rounds", type=int, default=3, help="Rounds, each running every DAW once in turn")
    ap.add_argument("--sample-rate", type=int, default=48000)
    ap.add_argument("--device", default="", help="The output device every DAW must play to (its name's start); empty: not checked")
    ap.add_argument("--idle-seconds", type=float, default=4.0)
    ap.add_argument("--warmup-seconds", type=float, default=3.0)
    ap.add_argument("--play-seconds", type=float, default=10.0)
    ap.add_argument("--midi-plugin", default=DEFAULT_MIDI_PLUGIN)
    ap.add_argument("--midi-uid", default=DEFAULT_MIDI_UID, help="32-hex VST3 UID of the MIDI plugin (for the Live set)")
    ap.add_argument("--audio-plugin", default=DEFAULT_AUDIO_PLUGIN)
    ap.add_argument("--audio-uid", default=DEFAULT_AUDIO_UID, help="32-hex VST3 UID of the audio plugin (for the Live set)")
    ap.add_argument("--midi-channels", type=int, default=5, help="Number of independent MIDI channels")
    ap.add_argument("--audio-channels", type=int, default=5, help="Number of independent Audio channels")
    ap.add_argument("--tag", default="run")
    args = ap.parse_args()

    blooms = dict(b.split("=", 1) for b in args.bloom) or {"bloom": BLOOM_BIN}
    os.makedirs(RESULTS_DIR, exist_ok=True)
    assets = ensure_tools_and_assets(args.sample_rate, args)

    prefs_backup = None
    if args.ableton and args.ableton_patch_prefs:
        prefs_backup = os.path.join(WORK_DIR, "Preferences.cfg.backup")
        shutil.copy2(ABLETON_PREFS_CFG, prefs_backup)

    was_muted = get_system_mute()
    was_volume = get_output_volume()
    set_system_mute(True)

    results = {
        "timestamp": datetime.datetime.now().isoformat(),
        "tag": args.tag,
        "sample_rate": args.sample_rate,
        "rounds": args.rounds,
        "midi_plugin": args.midi_plugin,
        "audio_plugin": args.audio_plugin,
        "blooms": blooms,
        "runs": {},
    }

    quiet_deadline = time.monotonic() + args.load_wait_minutes * 60.0
    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, exit_on_signal)
    bloom_root = tempfile.mkdtemp(prefix="bloom-bench-")
    projects: dict[tuple[str, str], tuple[str, str] | str] = {}
    try:
        for buf in args.buffers:
            for scene in args.scenes:
                entry = {"scene": scene, "buffer_frames": buf, "daws": {}}
                results["runs"][f"{scene}_{buf}fr"] = entry
                expected_plugins = (
                    args.midi_channels if scene == "midi5"
                    else args.audio_channels if scene == "audio5"
                    else args.midi_channels + args.audio_channels
                )
                for _ in range(args.rounds):
                    if args.ableton:
                        wait_for_quiet(args.max_load, quiet_deadline)
                        try:
                            run = run_ableton_bench(
                                assets["als_files"][scene], args.sample_rate, buf,
                                args.idle_seconds, args.warmup_seconds, args.play_seconds,
                                expected_plugins, args.ableton_patch_prefs, args.device,
                            )
                        except Exception as e:
                            # Only a Live this run started can be running here (none ran before it).
                            kill_ableton()
                            log(f"  ableton FAILED: {e}")
                            run = {"daw": "ableton", "failed": str(e)}
                        entry["daws"].setdefault("ableton", []).append(run)
                    n_midi, n_audio = scene_counts(scene, args.midi_channels, args.audio_channels)
                    for headless in [m == "headless" for m in args.modes]:
                        for label, path in blooms.items():
                            name = f"{label}-{'headless' if headless else 'gui'}"
                            try:
                                if (label, scene) not in projects:
                                    try:
                                        projects[(label, scene)] = build_bloom_project(
                                            label, path, args.bloom_port, scene, assets, buf,
                                            args.midi_plugin, args.audio_plugin, n_midi, n_audio, bloom_root,
                                        )
                                    except (RuntimeError, urllib.error.URLError) as e:
                                        projects[(label, scene)] = f"could not make the project: {e}"
                                made = projects[(label, scene)]
                                if isinstance(made, str):
                                    raise RuntimeError(made)
                                wait_for_quiet(args.max_load, quiet_deadline)
                                run = run_bloom_bench(
                                    scene, headless, label, path, args.bloom_port, args.sample_rate, buf,
                                    args.idle_seconds, args.warmup_seconds, args.play_seconds,
                                    made[0], made[1], n_midi, n_audio, args.device,
                                )
                            except (RuntimeError, urllib.error.URLError) as e:
                                # A build that cannot run the scene is a result too: it is recorded, not measured.
                                log(f"  {name} FAILED: {e}")
                                run = {"daw": name, "failed": str(e)}
                            entry["daws"].setdefault(name, []).append(run)
    finally:
        set_system_mute(was_muted)
        if was_volume is not None:
            set_output_volume(was_volume)
        shutil.rmtree(bloom_root, ignore_errors=True)
        if prefs_backup and os.path.exists(prefs_backup):
            shutil.copy2(prefs_backup, ABLETON_PREFS_CFG)
            log("Restored original Ableton Preferences.cfg")
        ts = datetime.datetime.now().strftime("%Y%m%d_%H%M%S")
        out_json = os.path.join(RESULTS_DIR, f"{ts}_{args.tag}.json")
        with open(out_json, "w") as f:
            json.dump(results, f, indent=2)
        log(f"Saved results to {out_json}")
    print_comparison_table(results)
    # Every dimension's direction against the run before this one.
    subprocess.run([sys.executable, os.path.join(SCRIPT_DIR, "verdict.py"), out_json], check=False)


if __name__ == "__main__":
    main()
