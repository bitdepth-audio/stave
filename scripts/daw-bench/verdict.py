#!/usr/bin/env python3
"""The verdict on a daw-bench run: every dimension's direction against the run
before it, in the owner's order (a dropout first, the mean last), so a gain on
one cannot hide a loss on another.

    scripts/daw-bench/verdict.py results/NEW.json                 # against the run before it
    scripts/daw-bench/verdict.py NEW.json --against OLD.json
    scripts/daw-bench/verdict.py NEW.json --against NEW.json --pair cand-headless=base-headless
    scripts/daw-bench/verdict.py NEW.json --check                 # exit 1 when anything is worse

A results file holds runs (scene and buffer size), each with the DAWs it
measured, each a list of rounds (or one round). Every number is the median of
its rounds with its spread (lowest and highest round). A dimension is worse
when the new median is past the old run's spread in the bad direction, better
when past it in the good one, and the same otherwise (the spread is shown):

  1 dropout     late blocks, overloads and stream misses while playing and
                idle; the worst block (max) and p99.9 of the callback time
                as a share of the period
  2 sound       the main meter's peak and the tracks sounding: neither may
                move past the spread
  3 headroom    not measured by this bench: bitdepth-bench --headroom
  4 efficiency  CPU playing and idle (process, audio threads, interface),
                memory, context switches, wake-ups, load time

Only runs and DAWs present in both files are compared; the old run is the
newest earlier results file that has one.
"""
import argparse
import glob
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
RESULTS = os.path.join(HERE, "results")

LOWER, HIGHER, EQUAL = "lower", "higher", "equal"
# (criterion, label, path, better)
DIMENSIONS = [
    (1, "late blocks playing", ["play_perf", "late_blocks"], LOWER),
    (1, "overloads playing", ["play_perf", "overloads"], LOWER),
    (1, "stream misses playing", ["play_perf", "stream_misses"], LOWER),
    (1, "worst block playing, % period", ["play_perf", "max"], LOWER),
    (1, "p99.9 block playing, % period", ["play_perf", "p999"], LOWER),
    (1, "late blocks idle", ["idle_perf", "late_blocks"], LOWER),
    (1, "overloads idle", ["idle_perf", "overloads"], LOWER),
    (1, "worst block idle, % period", ["idle_perf", "max"], LOWER),
    (1, "p99.9 block idle, % period", ["idle_perf", "p999"], LOWER),
    (2, "main peak, linear", ["meters", "main"], EQUAL),
    (2, "tracks sounding", ["meters", "tracks_sounding"], EQUAL),
    (4, "CPU playing %", ["play", "cpu_mean_pct"], LOWER),
    (4, "audio threads playing %", ["play", "rt_audio_cpu_pct"], LOWER),
    (4, "interface thread playing %", ["play", "main_ui_cpu_pct"], LOWER),
    (4, "mean block playing, % period", ["play_perf", "mean"], LOWER),
    (4, "CPU idle %", ["idle", "cpu_mean_pct"], LOWER),
    (4, "audio threads idle %", ["idle", "rt_audio_cpu_pct"], LOWER),
    (4, "memory MB", ["play", "phys_footprint_mb"], LOWER),
    (4, "context switches /s", ["play", "csw_per_sec"], LOWER),
    (4, "wake-ups /s", ["play", "interrupt_wkups_per_sec"], LOWER),
    (4, "idle wake-ups /s", ["idle", "pkg_idle_wkups_per_sec"], LOWER),
    (4, "load time s", ["load_s"], LOWER),
]
CRITERIA = {1: "dropout", 2: "sound", 3: "headroom", 4: "efficiency"}


def value(run, path):
    for k in path:
        if not isinstance(run, dict) or k not in run:
            return None
        run = run[k]
    if not isinstance(run, (int, float)) or isinstance(run, bool):
        return None
    # Block times are shares of the period: shown as percentages.
    return float(run) * (100.0 if path[0].endswith("_perf") and path[1] in ("max", "p999", "mean") else 1.0)


def rounds(entry):
    """A DAW's rounds that did not fail (a file from before rounds holds one dict)."""
    runs = entry if isinstance(entry, list) else [entry]
    return [r for r in runs if isinstance(r, dict) and not r.get("failed") and not r.get("error")]


def stats(runs, path):
    v = sorted(x for x in (value(r, path) for r in runs) if x is not None)
    if not v:
        return None
    n = len(v)
    med = v[n // 2] if n % 2 else (v[n // 2 - 1] + v[n // 2]) / 2.0
    return med, v[0], v[-1]


def direction(new, old, better):
    med, (_, lo, hi) = new[0], old
    if lo <= med <= hi:
        return "same"
    if better == EQUAL:
        return "CHANGED"
    up = med > hi
    return "worse" if up == (better == LOWER) else "better"


def judge(new, old, pairs):
    """Every dimension of every run and DAW both files hold: (run, daw, criterion, label, new, old, verdict)."""
    lines = []
    for key, run in new["runs"].items():
        was_run = old["runs"].get(key)
        if was_run is None:
            continue
        for daw, entry in run["daws"].items():
            was = was_run["daws"].get(pairs.get(daw, daw))
            if was is None:
                continue
            now_rounds, was_rounds = rounds(entry), rounds(was)
            if not now_rounds or not was_rounds:
                continue
            for criterion, label, path, better in DIMENSIONS:
                a, b = stats(now_rounds, path), stats(was_rounds, path)
                if a is None or b is None:
                    continue
                lines.append((key, daw, criterion, label, a, b, direction(a, b, better)))
    return lines


def previous(path):
    """The newest results file before `path` (by its timestamped name)."""
    files = sorted(glob.glob(os.path.join(os.path.dirname(os.path.abspath(path)), "*.json")))
    earlier = [f for f in files if os.path.basename(f) < os.path.basename(path)]
    return earlier[-1] if earlier else None


def report(lines, new_name, old_name):
    print(f"\n## Verdict: {new_name} against {old_name}")
    print("median [lowest..highest round]; worse/better: past the old run's spread\n")
    print("| run | DAW | criterion | dimension | now | before | direction |")
    print("|---|---|---|---|---|---|---|")
    for key, daw, criterion, label, a, b, verdict in lines:
        print(f"| {key} | {daw} | {criterion} {CRITERIA[criterion]} | {label} | "
              f"{a[0]:.2f} [{a[1]:.2f}..{a[2]:.2f}] | {b[0]:.2f} [{b[1]:.2f}..{b[2]:.2f}] | {verdict} |")
    print("\n3 headroom: not measured by this bench (bitdepth-bench --headroom).")
    bad = [line for line in lines if line[6] in ("worse", "CHANGED")]
    for criterion in sorted(CRITERIA):
        mine = [line for line in lines if line[2] == criterion]
        if not mine:
            continue
        counts = {d: sum(1 for line in mine if line[6] == d) for d in ("worse", "CHANGED", "better", "same")}
        print(f"{criterion} {CRITERIA[criterion]}: " + ", ".join(f"{n} {d}" for d, n in counts.items() if n))
    return bad


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("new", help="a daw-bench results file")
    p.add_argument("--against", help="the run to compare with (default: the newest earlier file beside it)")
    p.add_argument("--pair", action="append", default=[], metavar="NEW=OLD",
                   help="compare DAW NEW of the new file with DAW OLD of the old one (repeatable)")
    p.add_argument("--check", action="store_true", help="exit 1 when any dimension is worse or sound changed")
    args = p.parse_args()
    against = args.against or previous(args.new)
    if against is None:
        print("no earlier run to compare with: this one is the first")
        return 0
    with open(args.new) as f:
        new = json.load(f)
    with open(against) as f:
        old = json.load(f)
    lines = judge(new, old, dict(x.split("=", 1) for x in args.pair))
    if not lines:
        print(f"nothing in common with {os.path.basename(against)}")
        return 0
    bad = report(lines, os.path.basename(args.new), os.path.basename(against))
    if bad:
        print(f"verdict: {len(bad)} dimensions worse or changed (the rows marked above)")
        return 1 if args.check else 0
    print("verdict: nothing worse")
    return 0


if __name__ == "__main__":
    sys.exit(main())
