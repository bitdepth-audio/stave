#!/usr/bin/env python3
"""What instruction counts cannot see of the engine, measured on a reference
machine and kept: block times against the deadline (mean, p99, worst) and
the CPU, instructions and cycles a block costs, serial and on 1 to 8
workers, for the Bloom-shaped session of bitdepth-bench.

    scripts/bitdepth-bench-history.py            # measure, compare with the last entry, append
    scripts/bitdepth-bench-history.py --check    # the same, and fail on a regression
    scripts/bitdepth-bench-history.py --dry-run  # measure and compare, append nothing

Every configuration runs ROUNDS times, the whole matrix once a round, so a
burst of other work on the machine lands on every row alike; an entry
keeps each number's median and its spread (lowest and highest round), with
the machine's load average before and after. One JSON object a line in
crates/bitdepth-engine/benches/history.jsonl, compared only with the last
entry from the same host.

What a comparison holds to (--check):
  * instructions per block of the serial rows, +2%: they do not depend on
    what else the machine is doing (the spread of an entry shows it);
  * cycles and CPU time per block, and the mean and p99 block time, +15%,
    and only when both entries were measured at a load average under 3:
    on a busy machine they move by more than any change to the engine.
The worst block is recorded and never gated: one late block in a run is
the machine's, not the engine's, until it repeats across rounds.
"""
import argparse
import datetime
import json
import os
import platform
import statistics
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
HISTORY = os.path.join(ROOT, "crates/bitdepth-engine/benches/history.jsonl")
METRICS = ["instructions_per_block", "cycles_per_block", "cpu_us_per_block", "mean_us", "p99_us", "max_us"]
QUIET = 3.0


def measure(args):
    subprocess.run(
        ["cargo", "build", "--release", "--locked", "-q", "-p", "bitdepth-engine", "--bin", "bitdepth-bench"],
        cwd=ROOT, check=True)
    bench = [os.path.join(ROOT, "target/release/bitdepth-bench"), "--json", "--graphs", args.graphs,
             "--frames", args.frames, "--workers", args.workers, "--seconds", str(args.seconds),
             "--pool", "both"]
    before, rounds = os.getloadavg(), {}
    for _ in range(args.rounds):
        for row in json.loads(subprocess.run(bench, capture_output=True, text=True, check=True).stdout):
            for wall in ("mean", "p99", "max"):
                row[wall + "_us"] = row[wall] * row["period_us"]
            key = "%s/%d/%s%d" % (row["graph"], row["frames"], row["mode"][0], row["workers"])
            rounds.setdefault(key, []).append(row)
    rows = {}
    for key, runs in rounds.items():
        rows[key] = {"xruns": sum(r["xruns"] for r in runs)}
        for m in METRICS:
            values = [r[m] for r in runs if r[m] is not None]
            if values:
                rows[key][m] = [round(statistics.median(values), 1), round(min(values), 1), round(max(values), 1)]
    rev = args.rev or subprocess.run(
        ["git", "rev-parse", "--short", "HEAD"], cwd=ROOT, capture_output=True, text=True).stdout
    return {
        "date": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "rev": rev.strip() or None,
        "host": platform.node(),
        "machine": platform.machine(),
        "load": [round(before[0], 2), round(os.getloadavg()[0], 2)],
        "rounds": args.rounds,
        "seconds": args.seconds,
        "rows": rows,
    }


def last_entry(path, host):
    if not os.path.exists(path):
        return None
    with open(path) as f:
        entries = [json.loads(line) for line in f if line.strip()]
    return next((e for e in reversed(entries) if e["host"] == host), None)


def compare(old, new):
    """Print every row against the last entry; return the rows that regressed."""
    quiet = max(old["load"] + new["load"]) < QUIET
    print("against %s (%s), load then %s, now %s%s" % (
        old["rev"], old["date"], old["load"], new["load"],
        "" if quiet else ": too busy to hold times, instructions only"))
    bad = []
    for key, row in new["rows"].items():
        was = old["rows"].get(key)
        if was is None:
            continue
        cells = []
        for m in METRICS:
            if m not in row or m not in was:
                continue
            change = (row[m][0] - was[m][0]) / was[m][0] * 100 if was[m][0] else 0.0
            serial = key.endswith("/s1")
            held = (m == "instructions_per_block" and serial and change > 2) or (
                quiet and m not in ("instructions_per_block", "max_us") and change > 15)
            cells.append("%s %.0f [%.0f..%.0f] %+.1f%%%s" % (
                m.split("_")[0], row[m][0], row[m][1], row[m][2], change, " REGRESSED" if held else ""))
            if held:
                bad.append("%s %s" % (key, m))
        print("  %-22s %s" % (key, " | ".join(cells)))
    return bad


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--rounds", type=int, default=7)
    p.add_argument("--seconds", type=float, default=3.0)
    p.add_argument("--graphs", default="session64,bare64")
    p.add_argument("--frames", default="64,256")
    p.add_argument("--workers", default="0,1,2,4,8")
    p.add_argument("--history", default=HISTORY)
    p.add_argument("--rev", help="the commit measured, where the tree is a copy without git")
    p.add_argument("--check", action="store_true", help="fail when a held number regressed")
    p.add_argument("--dry-run", action="store_true", help="do not append the entry")
    args = p.parse_args()
    entry = measure(args)
    old = last_entry(args.history, entry["host"])
    bad = compare(old, entry) if old else []
    if old is None:
        print("no earlier entry from %s: this one is the first" % entry["host"])
    if bad and args.check:
        print("regressed: " + ", ".join(bad))
        return 1
    if not args.dry_run:
        with open(args.history, "a") as f:
            f.write(json.dumps(entry, separators=(",", ":")) + "\n")
        print("appended to " + os.path.relpath(args.history, ROOT))
    return 0


if __name__ == "__main__":
    sys.exit(main())
