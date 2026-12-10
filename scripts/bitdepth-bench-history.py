#!/usr/bin/env python3
"""What instruction counts cannot see of the engine, measured on a reference
machine and kept: block times against the deadline (mean, p99, p99.9 and
the worst block), late blocks, and the CPU, instructions and cycles a block
costs, serial and on 1 to 8 workers, for the Bloom-shaped sessions of
bitdepth-bench; and with --headroom, how much a session holds before a
block is late.

    scripts/bitdepth-bench-history.py            # measure, compare with the last entry, append
    scripts/bitdepth-bench-history.py --check    # the same, and fail on a regression
    scripts/bitdepth-bench-history.py --dry-run  # measure and compare, append nothing
    scripts/bitdepth-bench-history.py --headroom # the headroom search too, kept in its own history
    scripts/bitdepth-bench-history.py --bench path/to/bitdepth-bench   # a binary built earlier

Every configuration runs ROUNDS times, the whole matrix once a round, so a
burst of other work on the machine lands on every row alike; an entry
keeps each number's median and its spread (lowest and highest round), with
the machine's load average before and after. One JSON object a line in
crates/bitdepth-engine/benches/history.jsonl (headroom.jsonl for the
search), compared only with the last entry from the same host.

What a comparison holds to (--check), in the owner's order: a dropout
first, the mean last.
  1. Late blocks: a row with none in the last entry that has one now.
     The worst block (max) and p99.9 of the block time: the new median
     above the last entry's spread (its highest round).
  3. Headroom (--headroom): the most tracks a buffer size holds, the new
     median below the last entry's lowest round; the smallest buffer a
     graph holds, the new median above the last entry's highest round.
  4. Instructions per block of the serial rows, +2%: they do not depend on
     what else the machine is doing (the spread of an entry shows it).
     Cycles and CPU time per block, the mean and p99 block time, +15%.
Everything measured on the clock (all but instructions) is held only when
both entries were measured at a load average under 3: on a busy machine it
moves by more than any change to the engine. The block times are shown as
a share of the period, the deadline a block is late past.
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
BENCHES = os.path.join(ROOT, "crates/bitdepth-engine/benches")
HISTORY = os.path.join(BENCHES, "history.jsonl")
HEADROOM = os.path.join(BENCHES, "headroom.jsonl")
WALLS = ["mean", "p99", "p999", "max"]
METRICS = ["instructions_per_block", "cycles_per_block", "cpu_us_per_block"] + [w + "_us" for w in WALLS]
# The worst blocks: held to the last entry's spread, not to a percentage.
WORST = ("p999_us", "max_us")
QUIET = 3.0


def bench_binary(args):
    if args.bench:
        return args.bench
    subprocess.run(
        ["cargo", "build", "--release", "--locked", "-q", "-p", "bitdepth-engine", "--bin", "bitdepth-bench"],
        cwd=ROOT, check=True)
    return os.path.join(ROOT, "target/release/bitdepth-bench")


def spread(values):
    return [round(statistics.median(values), 1), round(min(values), 1), round(max(values), 1)]


def entry(args, rows, before):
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


def measure(args, bench):
    cmd = [bench, "--json", "--graphs", args.graphs, "--frames", args.frames, "--workers", args.workers,
           "--seconds", str(args.seconds)]
    before, rounds = os.getloadavg(), {}
    for _ in range(args.rounds):
        for row in json.loads(subprocess.run(cmd, capture_output=True, text=True, check=True).stdout):
            for wall in WALLS:
                row[wall + "_us"] = row[wall] * row["period_us"]
            key = "%s/%d/%s%d" % (row["graph"], row["frames"], row["mode"][0], row["workers"])
            rounds.setdefault(key, []).append(row)
    rows = {}
    for key, runs in rounds.items():
        rows[key] = {"xruns": sum(r["xruns"] for r in runs), "period_us": runs[0]["period_us"]}
        for m in METRICS:
            values = [r[m] for r in runs if r[m] is not None]
            if values:
                rows[key][m] = spread(values)
    return entry(args, rows, before)


def search(args, bench):
    """The headroom search, ROUNDS times: tracks per buffer size, smallest buffer per graph."""
    cmd = [bench, "--headroom", "--json", "--graphs", args.headroom_graphs, "--frames", args.headroom_frames,
           "--workers", args.headroom_workers, "--seconds", str(args.headroom_seconds)]
    before, rounds = os.getloadavg(), {}
    for _ in range(args.headroom_rounds):
        for row in json.loads(subprocess.run(cmd, capture_output=True, text=True, check=True).stdout):
            mode = "%s%d" % (row["mode"][0], row["workers"])
            if row["kind"] == "tracks":
                rounds.setdefault("tracks/%d/%s" % (row["frames"], mode), []).append(row["tracks"])
            else:
                # A graph that holds at no size: past the largest tried.
                frames = row["frames"] if row["frames"] is not None else 1 << 20
                rounds.setdefault("buffer/%s/%s" % (row["graph"], mode), []).append(frames)
    rows = {key: spread(values) for key, values in rounds.items()}
    e = entry(args, rows, before)
    e["rounds"], e["seconds"] = args.headroom_rounds, args.headroom_seconds
    return e


def last_entry(path, host):
    if not os.path.exists(path):
        return None
    with open(path) as f:
        entries = [json.loads(line) for line in f if line.strip()]
    return next((e for e in reversed(entries) if e["host"] == host), None)


def is_quiet(old, new):
    return max(old["load"] + new["load"]) < QUIET


def compare(old, new):
    """Print every row against the last entry; return the regressions, one line each."""
    quiet = is_quiet(old, new)
    print("against %s (%s), load then %s, now %s%s" % (
        old["rev"], old["date"], old["load"], new["load"],
        "" if quiet else ": too busy to hold times, instructions only"))
    print("  block times as %% of the period: median [lowest..highest round] change")
    bad = []
    for key, row in new["rows"].items():
        was = old["rows"].get(key)
        if was is None:
            continue
        cells = []
        late, late_was = row["xruns"], was["xruns"]
        appeared = quiet and late > 0 and late_was == 0
        cells.append("late %d (was %d)%s" % (late, late_was, " REGRESSED" if appeared else ""))
        if appeared:
            bad.append((key, "late blocks", "%d, was 0" % late))
        period = row.get("period_us")
        for m in METRICS:
            if m not in row or m not in was:
                continue
            change = (row[m][0] - was[m][0]) / was[m][0] * 100 if was[m][0] else 0.0
            if m in WORST:
                held = quiet and row[m][0] > was[m][2]
            elif m == "instructions_per_block":
                held = key.endswith("/s1") and change > 2
            else:
                held = quiet and change > 15
            if m.endswith("_us") and m != "cpu_us_per_block" and period:
                shown = "%s %.1f%% [%.1f..%.1f] was %.1f%% [%.1f..%.1f]" % (
                    m[:-3], *(v / period * 100 for v in row[m]), *(v / period * 100 for v in was[m]))
            else:
                shown = "%s %.0f [%.0f..%.0f] %+.1f%%" % (m.split("_")[0], *row[m], change)
            cells.append(shown + (" REGRESSED" if held else ""))
            if held:
                bad.append((key, m, shown))
        print("  %-22s %s" % (key, " | ".join(cells)))
    return bad


def compare_headroom(old, new):
    """Print the search against the last entry; return the regressions."""
    quiet = is_quiet(old, new)
    print("headroom against %s (%s), load then %s, now %s%s" % (
        old["rev"], old["date"], old["load"], new["load"], "" if quiet else ": too busy to hold"))
    bad = []
    for key, row in new["rows"].items():
        was = old["rows"].get(key)
        if was is None:
            continue
        # More tracks is better; a smaller buffer is better.
        if key.startswith("tracks/"):
            held = quiet and row[0] < was[1]
        else:
            held = quiet and row[0] > was[2]
        shown = "%g [%g..%g] was %g [%g..%g]" % (*row, *was)
        print("  %-26s %s%s" % (key, shown, " REGRESSED" if held else ""))
        if held:
            bad.append((key, "headroom", shown))
    return bad


def keep(path, e, dry_run):
    if not dry_run:
        with open(path, "a") as f:
            f.write(json.dumps(e, separators=(",", ":")) + "\n")
        print("appended to " + os.path.relpath(path, ROOT))


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--rounds", type=int, default=7)
    p.add_argument("--seconds", type=float, default=3.0)
    p.add_argument("--graphs", default="session64,bare64,beat16")
    p.add_argument("--frames", default="64,256")
    p.add_argument("--workers", default="0,1,2,4,8")
    p.add_argument("--history", default=HISTORY)
    p.add_argument("--headroom", action="store_true", help="also search for headroom (headroom.jsonl)")
    p.add_argument("--headroom-history", default=HEADROOM)
    p.add_argument("--headroom-rounds", type=int, default=3)
    p.add_argument("--headroom-seconds", type=float, default=5.0)
    p.add_argument("--headroom-frames", default="64,128,256")
    p.add_argument("--headroom-graphs", default="session64,beat16")
    p.add_argument("--headroom-workers", default="4", help="4: what Bloom runs on an M1")
    p.add_argument("--bench", help="a bitdepth-bench built earlier (an A/B's other side); default: build it")
    p.add_argument("--rev", help="the commit measured, where the tree is a copy without git")
    p.add_argument("--report", help="write the regressions here as JSON (one object per regressed dimension)")
    p.add_argument("--check", action="store_true", help="fail when a held number regressed")
    p.add_argument("--dry-run", action="store_true", help="do not append the entries")
    args = p.parse_args()
    bench = bench_binary(args)
    bad = []
    measured = [(args.history, measure(args, bench), compare)]
    if args.headroom:
        measured.append((args.headroom_history, search(args, bench), compare_headroom))
    for path, e, against in measured:
        old = last_entry(path, e["host"])
        if old is None:
            print("no earlier entry from %s in %s: this one is the first" % (e["host"], os.path.basename(path)))
        else:
            bad += [(old["rev"], e["rev"]) + b for b in against(old, e)]
        keep(path, e, args.dry_run)
    if args.report:
        with open(args.report, "w") as f:
            json.dump([{"was": was, "now": now, "row": row, "dimension": dim, "numbers": shown}
                       for was, now, row, dim, shown in bad], f, indent=1)
    if bad:
        print("regressed: " + ", ".join("%s %s" % (row, dim) for _, _, row, dim, _ in bad))
        if args.check:
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
