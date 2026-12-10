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


SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.abspath(os.path.join(SCRIPT_DIR, "..", ".."))
WORK_DIR = os.path.join(SCRIPT_DIR, "work")
RESULTS_DIR = os.path.join(SCRIPT_DIR, "results")
PROFILER_BIN = os.path.join(SCRIPT_DIR, "mac_profiler")
BLOOM_BIN = os.path.join(REPO_ROOT, "target", "release", "bitdepth")

ABLETON_APP = "/Applications/Ableton Live 12 Suite.app"
ABLETON_PREFS_DIR = os.path.expanduser("~/Library/Preferences/Ableton/Live 12.4.16")
ABLETON_PREFS_CFG = os.path.join(ABLETON_PREFS_DIR, "Preferences.cfg")
ABLETON_LOG = os.path.join(ABLETON_PREFS_DIR, "Log.txt")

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


def lookup_ableton_vst3_uid(plugin_name: str) -> str:
    """Resolve a VST3 plugin's 32-hex UID from Ableton's PluginScanDb.txt by name."""
    db_path = os.path.join(ABLETON_PREFS_DIR, "PluginScanDb.txt")
    if not os.path.exists(db_path):
        raise RuntimeError(f"Ableton PluginScanDb.txt not found at {db_path}")
    target = plugin_name.lower()
    best = None
    with open(db_path, "r", errors="replace") as f:
        for line in f:
            if "device:vst3:" not in line:
                continue
            # Format: idx,file_idx,"device:vst3:kind:xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx","Name",...
            parts = line.split('"')
            if len(parts) < 4:
                continue
            dev_uri = parts[1]
            name = parts[3]
            if name.lower() == target:
                uid = dev_uri.split(":")[-1].replace("-", "")
                return uid
            if target in name.lower() and best is None:
                best = dev_uri.split(":")[-1].replace("-", "")
    if best:
        return best
    raise RuntimeError(f"VST3 plugin {plugin_name!r} not found in Ableton PluginScanDb.txt")


def ensure_tools_and_assets(sample_rate: int, args: argparse.Namespace) -> dict:
    if not os.path.exists(PROFILER_BIN):
        log("Compiling mac_profiler...")
        run_cmd(["clang", "-O2", "-Wall", "-Wextra", "-o", PROFILER_BIN, os.path.join(SCRIPT_DIR, "mac_profiler.c")])

    assets_dir = os.path.join(WORK_DIR, "assets")
    r = run_cmd([sys.executable, os.path.join(SCRIPT_DIR, "assets.py"), "--out-dir", assets_dir, "--sample-rate", str(sample_rate)])
    assets = json.loads(r.stdout)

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
    run_cmd(["osascript", "-e", 'tell application "Ableton Live 12 Suite" to quit'], check=False)
    for _ in range(20):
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

    # 2. Patch Sample Rate (single float32 occurrence near end of file)
    sr_patched = False
    for known_sr in (44100.0, 48000.0, 88200.0, 96000.0):
        pat = struct.pack("<f", known_sr)
        p = data.rfind(pat, max(0, len(data) - 4096))
        if p >= 0:
            struct.pack_into("<f", data, p, float(sample_rate))
            sr_patched = True
            break
    if patched_bufs == 0 or not sr_patched:
        raise RuntimeError(f"Failed to patch Ableton Preferences.cfg (bufs={patched_bufs}, sr={sr_patched})")

    with open(ABLETON_PREFS_CFG, "wb") as f:
        f.write(data)
    log(f"Patched Ableton prefs: {patched_bufs} CoreAudioDevice slots -> {buffer_frames} fr, sample_rate -> {sample_rate} Hz")


def read_ableton_log_tail(offset: int) -> str:
    if not os.path.exists(ABLETON_LOG):
        return ""
    with open(ABLETON_LOG, "rb") as f:
        f.seek(offset)
        return f.read().decode("utf-8", errors="replace")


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


def dismiss_ableton_dialogs() -> None:
    """Dismiss crash-recovery or 'Do you want to save' dialogs if any appear."""
    script = '''
    tell application "System Events"
        if exists process "Live" then
            tell process "Live"
                set frontmost to true
                -- If a crash recovery dialog appears, click "No"
                if (count of windows) > 1 then
                    repeat with w in windows
                        try
                            if exists button "No" of w then
                                click button "No" of w
                            end if
                        end try
                    end repeat
                end if
            end tell
        end if
    end tell
    '''
    run_cmd(["osascript", "-e", script], check=False)


def ableton_toggle_play() -> None:
    script = '''
    tell application "Ableton Live 12 Suite" to activate
    delay 0.3
    tell application "System Events"
        tell process "Live"
            set frontmost to true
            key code 49
        end tell
    end tell
    '''
    run_cmd(["osascript", "-e", script], check=False)


def run_ableton_bench(als_path: str, sample_rate: int, buffer_frames: int, idle_s: float, warmup_s: float, play_s: float, expected_plugins: int) -> dict:
    kill_ableton()
    # Remove CrashRecoveryInfo.cfg so Ableton never blocks on a crash-recovery modal
    crash_rec = os.path.join(ABLETON_PREFS_DIR, "CrashRecoveryInfo.cfg")
    if os.path.exists(crash_rec):
        try:
            os.remove(crash_rec)
        except OSError:
            pass

    patch_ableton_prefs(sample_rate, buffer_frames)
    log_start = os.path.getsize(ABLETON_LOG) if os.path.exists(ABLETON_LOG) else 0

    log(f"Launching Ableton Live 12 ({os.path.basename(als_path)}, {buffer_frames} fr @ {sample_rate} Hz, {expected_plugins} plugins)...")
    t0 = time.monotonic()
    run_cmd(["open", "-a", ABLETON_APP, als_path])

    # Wait for Live PID, audio engine start, AND all expected VST3 plugins restored
    pid = None
    audio_info = {}
    deadline = t0 + 120.0
    while time.monotonic() < deadline:
        if pid is None:
            pid = find_pid_by_name("/Ableton Live 12 Suite.app/Contents/MacOS/Live")
        tail = read_ableton_log_tail(log_start)
        if "Failed to load command-line document" in tail or "is corrupt and cannot be loaded" in tail:
            kill_ableton()
            raise RuntimeError(f"Ableton failed to load {als_path}! Check {ABLETON_LOG}")
        audio_info = parse_ableton_audio_settings(tail)
        restored = tail.count("VST3: Restored:")
        if pid is not None and "buffer_frames" in audio_info and restored >= expected_plugins and "Begin ExchangeDocument" in tail:
            # Give Ableton 2s to finish wiring the loaded document
            time.sleep(2.0)
            break
        dismiss_ableton_dialogs()
        time.sleep(0.5)

    if pid is None:
        raise RuntimeError("Ableton Live 12 failed to launch")
    tail = read_ableton_log_tail(log_start)
    if tail.count("VST3: Restored:") < expected_plugins:
        kill_ableton()
        raise RuntimeError(f"Ableton only restored {tail.count('VST3: Restored:')}/{expected_plugins} plugins!")

    # Wait until initial plugin load CPU burst settles
    settle_deadline = time.monotonic() + 15.0
    while time.monotonic() < settle_deadline:
        dismiss_ableton_dialogs()
        snap = profile_pid(pid, 1.0, 250)
        if snap["cpu_mean_pct"] < 80.0:
            break
    load_s = time.monotonic() - t0
    log(f"  Ableton loaded in {load_s:.2f}s (pid={pid}, audio={audio_info})")

    # 1. Measure Idle (stopped)
    log(f"  Measuring Ableton idle ({idle_s:.0f}s)...")
    idle_stats = profile_pid(pid, idle_s, 250)

    # 2. Start playback via Spacebar
    log(f"  Starting Ableton playback (warmup {warmup_s:.0f}s + measure {play_s:.0f}s)...")
    ableton_toggle_play()
    time.sleep(warmup_s)
    play_stats = profile_pid(pid, play_s, 250)

    # Stop playback & quit cleanly
    ableton_toggle_play()
    time.sleep(0.3)
    kill_ableton()
    time.sleep(1.0)  # let CoreAudio release the device cleanly

    return {
        "daw": "ableton",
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
    if not plugins:
        http_req(base, "POST", "/api/scan")
        time.sleep(1.5)
        plugins = http_req(base, "GET", "/api/plugins")
    matches = [p for p in plugins if p.get("name", "").lower() == plugin_name.lower()]
    if not matches:
        matches = [p for p in plugins if plugin_name.lower() in p.get("name", "").lower()]
    if not matches:
        raise RuntimeError(f"Plugin {plugin_name!r} not found in Bloom catalog")
    # Prefer requested format (Vst3)
    matches.sort(key=lambda p: (p.get("format", "").lower() != prefer_format.lower(), len(p.get("name", ""))))
    return matches[0]["id"]


def run_bloom_bench(
    scene: str,
    headless: bool,
    assets: dict,
    buffer_frames: int,
    idle_s: float,
    warmup_s: float,
    play_s: float,
    midi_plugin_name: str,
    audio_plugin_name: str,
    midi_tracks_n: int = 5,
    audio_tracks_n: int = 5,
) -> dict:
    mode_name = "bloom-headless" if headless else "bloom-gui"
    port = 7359
    base = f"http://127.0.0.1:{port}"

    tmp_root = tempfile.mkdtemp(prefix=f"bloom-bench-{scene}-")
    profile_dir = os.path.join(tmp_root, "profile")
    project_dir = os.path.join(tmp_root, "project")
    os.makedirs(profile_dir, exist_ok=True)
    os.makedirs(project_dir, exist_ok=True)

    cmd = [
        BLOOM_BIN, "open",
        "--buffer", str(buffer_frames),
        "--port", str(port),
        "--profile", profile_dir,
        "--project", project_dir,
    ]
    if headless:
        cmd.append("--headless")

    log(f"Launching {mode_name} ({scene}, {buffer_frames} fr)...")
    t0 = time.monotonic()
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)

    try:
        st = wait_bloom_ready(base)

        # Delete default tracks/returns so scene is 100% identical to Ableton (bare master)
        for tr in st.get("tracks", []):
            http_req(base, "POST", f"/api/delete?track={tr['id']}")

        # Disable main limiter & metronome, set 120 BPM 4/4 loop 0..32 beats
        http_req(base, "POST", "/api/mixer?track=main&limiter=off&volume=0")
        http_req(base, "POST", "/api/transport?bpm=120&num=4&den=4&loop=on&loop_start=0&loop_len=32&metronome=off")

        midi_pid = resolve_bloom_plugin_id(base, midi_plugin_name, "Vst3")
        audio_pid = resolve_bloom_plugin_id(base, audio_plugin_name, "Vst3")

        with open(assets["midi_json"]) as f:
            midi_data = json.load(f)
        notes_param = ",".join(
            f"{n['start']:.4f}:{n['duration']:.4f}:{n['pitch']}:{n['velocity']/127.0:.3f}"
            for n in midi_data["notes"]
        )

        n_midi = midi_tracks_n if scene in ("midi5", "combined10") else 0
        n_audio = audio_tracks_n if scene in ("audio5", "combined10") else 0

        # Create 5 MIDI tracks + notes + Serum 2 VST3
        for i in range(n_midi):
            http_req(base, "POST", "/api/track?kind=midi")
            st = wait_bloom_not_busy(base)
            tid = st["tracks"][-1]["id"]
            http_req(base, "POST", f"/api/rename?track={tid}&name={urllib.parse.quote(f'MIDI {i+1}')}")
            http_req(base, "POST", f"/api/midi?track={tid}&start=0&beats=32&notes={urllib.parse.quote(notes_param)}")
            http_req(base, "POST", f"/api/plugin?track={tid}&add={urllib.parse.quote(midi_pid)}")
            wait_bloom_not_busy(base)

        # Create 5 Audio tracks + WAV clip + Serum 2 FX VST3
        wav_q = urllib.parse.quote(assets["wav"])
        for i in range(n_audio):
            http_req(base, "POST", "/api/track?kind=audio")
            st = wait_bloom_not_busy(base)
            tid = st["tracks"][-1]["id"]
            http_req(base, "POST", f"/api/rename?track={tid}&name={urllib.parse.quote(f'Audio {i+1}')}")
            http_req(base, "POST", f"/api/import?track={tid}&file={wav_q}&beat=0")
            wait_bloom_not_busy(base)
            http_req(base, "POST", f"/api/plugin?track={tid}&add={urllib.parse.quote(audio_pid)}")
            wait_bloom_not_busy(base)

        st = wait_bloom_not_busy(base)
        load_s = time.monotonic() - t0
        dev = st.get("device", {})
        audio_info = {
            "sample_rate": int(round(dev.get("sample_rate", 0))),
            "buffer_frames": int(dev.get("buffer_frames", 0)),
            "output_device": dev.get("output", ""),
        }
        log(f"  {mode_name} loaded in {load_s:.2f}s (pid={proc.pid}, audio={audio_info})")

        # 1. Measure Idle (stopped)
        http_req(base, "POST", "/api/perf")
        log(f"  Measuring {mode_name} idle ({idle_s:.0f}s)...")
        idle_stats = profile_pid(proc.pid, idle_s, 250)
        idle_perf = http_req(base, "GET", "/api/perf")

        # 2. Start playback
        log(f"  Starting {mode_name} playback (warmup {warmup_s:.0f}s + measure {play_s:.0f}s)...")
        http_req(base, "POST", "/api/start?beat=0")
        http_req(base, "POST", "/api/play")
        time.sleep(warmup_s)
        http_req(base, "POST", "/api/perf")
        play_stats = profile_pid(proc.pid, play_s, 250)
        play_perf = http_req(base, "GET", "/api/perf")

        http_req(base, "POST", "/api/stop")
        return {
            "daw": mode_name,
            "load_s": round(load_s, 2),
            "audio": audio_info,
            "idle": idle_stats,
            "idle_perf": idle_perf,
            "play": play_stats,
            "play_perf": play_perf,
        }
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        shutil.rmtree(tmp_root, ignore_errors=True)


def print_comparison_table(results: dict) -> None:
    print("\n" + "=" * 116)
    print("  ABLETON LIVE 12 SUITE vs BLOOM — HEAD-TO-HEAD PERFORMANCE BENCHMARK")
    print("=" * 116)

    for key, entry in results["runs"].items():
        buf = entry["buffer_frames"]
        scene = entry["scene"]
        daws = entry["daws"]
        print(f"\n>>> Scene: {scene.upper()}  |  Buffer: {buf} frames @ {results['sample_rate']} Hz")
        hdr = f"{'Metric':<28} {'Ableton GUI':>14} {'Bloom GUI':>14} {'Bloom Headless':>15} {'Bloom vs Ableton':>20}"
        print(hdr)
        print("-" * len(hdr))

        ab = daws.get("ableton")
        bg = daws.get("bloom-gui")
        bh = daws.get("bloom-headless")

        def get_val(d: dict | None, path: list[str]) -> float | None:
            cur = d
            for k in path:
                if not isinstance(cur, dict) or k not in cur:
                    return None
                cur = cur[k]
            return float(cur) if isinstance(cur, (int, float)) else None

        metrics = [
            ("Play Total CPU mean (%)", ["play", "cpu_mean_pct"], "%", True),
            ("Play Total CPU p95 (%)", ["play", "cpu_p95_pct"], "%", True),
            ("Play Total CPU max (%)", ["play", "cpu_max_pct"], "%", True),
            ("RT Audio Threads CPU (%)", ["play", "rt_audio_cpu_pct"], "%", True),
            ("RT Hottest Thread CPU (%)", ["play", "rt_max_thread_pct"], "%", True),
            ("Main / UI Thread CPU (%)", ["play", "main_ui_cpu_pct"], "%", True),
            ("Idle Stopped CPU (%)", ["idle", "cpu_mean_pct"], "%", True),
            ("Physical Memory (MB)", ["play", "phys_footprint_mb"], "MB", True),
            ("RSS Memory (MB)", ["play", "rss_mb"], "MB", True),
            ("Thread Count", ["play", "thread_count"], "", True),
            ("Context Switches (/s)", ["play", "csw_per_sec"], "/s", True),
            ("Pkg Idle Wakeups (/s)", ["play", "pkg_idle_wkups_per_sec"], "/s", True),
            ("Project Load Time (s)", ["load_s"], "s", True),
        ]

        for label, path, unit, lower_is_better in metrics:
            v_ab = get_val(ab, path)
            v_bg = get_val(bg, path)
            v_bh = get_val(bh, path)

            def fmt(v: float | None) -> str:
                if v is None:
                    return "-"
                return f"{v:.1f}{unit}" if unit in ("%", "MB", "/s") else (f"{v:.2f}{unit}" if unit == "s" else f"{v:.0f}")

            delta_str = "-"
            if v_ab is not None and v_bg is not None and v_ab > 0:
                pct = (v_bg - v_ab) / v_ab * 100.0
                win = (v_bg < v_ab) if lower_is_better else (v_bg > v_ab)
                tag = "WIN " if win else "LOSS"
                delta_str = f"{tag} {pct:+.1f}%"
            print(f"{label:<28} {fmt(v_ab):>14} {fmt(v_bg):>14} {fmt(v_bh):>15} {delta_str:>20}")

        # Print Bloom internal /api/perf breakdown
        for label, d in [("Bloom GUI /api/perf", bg), ("Bloom Headless /api/perf", bh)]:
            if d and isinstance(d.get("play_perf"), dict):
                p = d["play_perf"]
                print(
                    f"  {label}: util mean={p.get('mean', 0)*100:.1f}% p99={p.get('p99', 0)*100:.1f}% "
                    f"p99.9={p.get('p999', 0)*100:.1f}% max={p.get('max', 0)*100:.1f}%  "
                    f"late={p.get('late_blocks', 0)}/{p.get('blocks', 0)}  overloads={p.get('overloads', 0)}"
                )

    print("=" * 116 + "\n")


def main() -> None:
    ap = argparse.ArgumentParser(description="Ableton Live 12 vs Bloom repeatable performance benchmark")
    ap.add_argument("--buffers", type=int, nargs="+", default=[128, 64])
    ap.add_argument("--scenes", choices=["midi5", "audio5", "combined10"], nargs="+", default=["midi5", "audio5", "combined10"])
    ap.add_argument("--daws", choices=["ableton", "bloom-gui", "bloom-headless"], nargs="+", default=["ableton", "bloom-gui", "bloom-headless"])
    ap.add_argument("--sample-rate", type=int, default=48000)
    ap.add_argument("--idle-seconds", type=float, default=4.0)
    ap.add_argument("--warmup-seconds", type=float, default=3.0)
    ap.add_argument("--play-seconds", type=float, default=10.0)
    ap.add_argument("--midi-plugin", default=DEFAULT_MIDI_PLUGIN)
    ap.add_argument("--midi-uid", default=None, help="Optional 32-hex VST3 UID (auto-resolved from Ableton PluginScanDb.txt if omitted)")
    ap.add_argument("--audio-plugin", default=DEFAULT_AUDIO_PLUGIN)
    ap.add_argument("--audio-uid", default=None, help="Optional 32-hex VST3 UID (auto-resolved from Ableton PluginScanDb.txt if omitted)")
    ap.add_argument("--midi-channels", type=int, default=5, help="Number of independent MIDI channels")
    ap.add_argument("--audio-channels", type=int, default=5, help="Number of independent Audio channels")
    ap.add_argument("--tag", default="run")
    args = ap.parse_args()

    if args.midi_uid is None:
        args.midi_uid = lookup_ableton_vst3_uid(args.midi_plugin)
    if args.audio_uid is None:
        args.audio_uid = lookup_ableton_vst3_uid(args.audio_plugin)

    os.makedirs(RESULTS_DIR, exist_ok=True)
    assets = ensure_tools_and_assets(args.sample_rate, args)

    # Back up Ableton Preferences.cfg & system mute state
    prefs_backup = None
    if "ableton" in args.daws and os.path.exists(ABLETON_PREFS_CFG):
        prefs_backup = os.path.join(WORK_DIR, "Preferences.cfg.backup")
        shutil.copy2(ABLETON_PREFS_CFG, prefs_backup)

    was_muted = get_system_mute()
    set_system_mute(True)

    results = {
        "timestamp": datetime.datetime.now().isoformat(),
        "tag": args.tag,
        "sample_rate": args.sample_rate,
        "midi_plugin": args.midi_plugin,
        "audio_plugin": args.audio_plugin,
        "runs": {},
    }

    try:
        for buf in args.buffers:
            for scene in args.scenes:
                run_key = f"{scene}_{buf}fr"
                entry = {"scene": scene, "buffer_frames": buf, "daws": {}}
                results["runs"][run_key] = entry

                if "ableton" in args.daws:
                    expected_plugins = (
                        args.midi_channels if scene == "midi5"
                        else args.audio_channels if scene == "audio5"
                        else args.midi_channels + args.audio_channels
                    )
                    entry["daws"]["ableton"] = run_ableton_bench(
                        assets["als_files"][scene],
                        args.sample_rate,
                        buf,
                        args.idle_seconds,
                        args.warmup_seconds,
                        args.play_seconds,
                        expected_plugins,
                    )
                if "bloom-gui" in args.daws:
                    entry["daws"]["bloom-gui"] = run_bloom_bench(
                        scene, False, assets, buf,
                        args.idle_seconds, args.warmup_seconds, args.play_seconds,
                        args.midi_plugin, args.audio_plugin,
                        args.midi_channels, args.audio_channels,
                    )
                if "bloom-headless" in args.daws:
                    entry["daws"]["bloom-headless"] = run_bloom_bench(
                        scene, True, assets, buf,
                        args.idle_seconds, args.warmup_seconds, args.play_seconds,
                        args.midi_plugin, args.audio_plugin,
                        args.midi_channels, args.audio_channels,
                    )
    finally:
        set_system_mute(was_muted)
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
