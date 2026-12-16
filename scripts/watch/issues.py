#!/usr/bin/env python3
"""The perf watcher's last step: one GitHub issue per regressed dimension.

For each dimension that regressed tonight (the worst block, p99.9, late
blocks, headroom, instructions, ...), an open issue titled
"perf watch: <dimension> regressed" gets a comment with tonight's table, or is
opened with it. It files through `gh` when that is installed and
authenticated (`gh auth status`), or else through GitHub's REST API with a
token kept in the login keychain (service "stave-perf-watch"; a fine-grained
token for bitdepth-audio/stave with Issues: read and write). With neither,
or when filing fails, the tables are written to
WATCH_HOME/reports/regressed-<night>.md and a macOS notification says where. A night that could not measure (build or bench failed) is filed
the same way under "perf watch: the nightly run failed".
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
import urllib.request
from collections import OrderedDict

REPO = os.environ.get("WATCH_GH_REPO", "bitdepth-audio/stave")
LABEL = "perf-watch"
KEYCHAIN_SERVICE = "stave-perf-watch"


def engine_dimensions(path):
    """Regressions from bitdepth-bench-history.py --report, grouped by dimension."""
    if not os.path.exists(path):
        return OrderedDict()
    with open(path) as f:
        items = json.load(f)
    names = {"max_us": "worst block (max)", "p999_us": "p99.9 block time", "late blocks": "late blocks",
             "headroom": "headroom", "instructions_per_block": "engine instructions per block",
             "cycles_per_block": "engine cycles per block", "cpu_us_per_block": "engine CPU per block",
             "mean_us": "mean block time", "p99_us": "p99 block time"}
    dims = OrderedDict()
    for it in items:
        dim = names.get(it["dimension"], it["dimension"])
        dims.setdefault(dim, []).append("| %s | %s | %s | %s |" % (it["row"], it["numbers"], it["was"], it["now"]))
    return OrderedDict((d, ["| row | numbers | was | now |", "|---|---|---|---|"] + rows) for d, rows in dims.items())


def icount_dimension(path):
    """The REGRESSED, NEW and GONE lines of an icount.sh check."""
    if not os.path.exists(path):
        return []
    with open(path) as f:
        text = f.read()
    rows = [line.strip() for line in text.splitlines() if "REGRESSED" in line or "NEW" in line or "GONE" in line]
    return ["```", "stage  baseline  now  change"] + rows + ["```"] if rows else ["```", text[-3000:], "```"]


def gh_ready():
    if shutil.which("gh") is None:
        return False
    return subprocess.run(["gh", "auth", "status", "--hostname", "github.com"],
                          capture_output=True).returncode == 0


def keychain_token():
    found = subprocess.run(["security", "find-generic-password", "-s", KEYCHAIN_SERVICE, "-w"],
                           capture_output=True, text=True)
    return found.stdout.strip() if found.returncode == 0 else None


def api(token, method, path, payload=None):
    req = urllib.request.Request(
        "https://api.github.com" + path, method=method,
        data=None if payload is None else json.dumps(payload).encode(),
        headers={"Authorization": "Bearer " + token, "Accept": "application/vnd.github+json",
                 "User-Agent": "stave-perf-watch"})
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.loads(r.read() or b"null")


def file_issue_api(token, title, body):
    """The same as file_issue, through the REST API."""
    try:
        page = api(token, "GET", "/repos/%s/issues?state=open&per_page=100" % REPO)
        same = [i for i in page if i["title"] == title and "pull_request" not in i]
        if same:
            done = api(token, "POST", "/repos/%s/issues/%d/comments" % (REPO, same[0]["number"]), {"body": body})
        else:
            done = api(token, "POST", "/repos/%s/issues" % REPO, {"title": title, "body": body})
        print(done.get("html_url", ""))
        return True
    except Exception as e:  # noqa: BLE001 - any failure leaves the report file
        print("filing through the API failed: %s" % e, file=sys.stderr)
        return False


def file_issue(title, body):
    """Comment on the open issue with this title, or open one. True when filed."""
    found = subprocess.run(
        ["gh", "issue", "list", "--repo", REPO, "--state", "open", "--search", 'in:title "%s"' % title,
         "--json", "number,title"], capture_output=True, text=True)
    if found.returncode != 0:
        print(found.stderr, file=sys.stderr)
        return False
    same = [i for i in json.loads(found.stdout or "[]") if i["title"] == title]
    if same:
        cmd = ["gh", "issue", "comment", str(same[0]["number"]), "--repo", REPO, "--body", body]
    else:
        cmd = ["gh", "issue", "create", "--repo", REPO, "--title", title, "--body", body]
        # The label only where the repository has it.
        labels = subprocess.run(["gh", "label", "list", "--repo", REPO, "--search", LABEL, "--json", "name"],
                                capture_output=True, text=True)
        if labels.returncode == 0 and any(x["name"] == LABEL for x in json.loads(labels.stdout or "[]")):
            cmd += ["--label", LABEL]
    done = subprocess.run(cmd, capture_output=True, text=True)
    print((done.stdout or done.stderr).strip())
    return done.returncode == 0


def notify(message):
    """A silent notification (no sound name); WATCH_NOTIFY=0 leaves it out."""
    if os.environ.get("WATCH_NOTIFY") == "0":
        return
    subprocess.run(["osascript", "-e", 'display notification "%s" with title "stave perf watch"' % message],
                   capture_output=True)


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--rev", required=True)
    p.add_argument("--night", required=True)
    p.add_argument("--reports", required=True)
    p.add_argument("--engine", type=int, required=True, help="bitdepth-bench-history.py's exit status")
    p.add_argument("--icount-stages", type=int, required=True)
    p.add_argument("--icount-blocks", type=int, required=True)
    args = p.parse_args()
    r = args.reports
    dims = engine_dimensions(os.path.join(r, "engine-%s.json" % args.night))
    failed = []
    if args.engine != 0 and not dims:
        failed.append("bitdepth-bench-history.py exited %d without a regression report" % args.engine)
    for status, suite in ((args.icount_stages, "stages"), (args.icount_blocks, "blocks")):
        path = os.path.join(r, "icount-%s-%s.txt" % (suite, args.night))
        if status == 1:
            dims["instructions on Apple Silicon (%s)" % suite] = icount_dimension(path)
        elif status != 0:
            failed.append("icount.sh (%s) exited %d" % (suite, status))
    if failed:
        dims["the nightly run failed"] = ["- " + f for f in failed]
    if not dims:
        print("perf watch: nothing regressed at %s" % args.rev)
        return 0
    head = ("main at %s, night of %s, on %s. Measured by scripts/watch/nightly.sh; "
            "regressed means past the last entry's spread (see the scripts' docs).\n\n" % (
                args.rev, args.night, os.uname().nodename))
    bodies = OrderedDict(("perf watch: %s regressed" % d if d != "the nightly run failed" else "perf watch: " + d,
                          head + "\n".join(rows)) for d, rows in dims.items())
    unfiled = OrderedDict(bodies)
    use_gh = gh_ready()
    token = None if use_gh else keychain_token()
    if use_gh or token:
        for title, body in bodies.items():
            if file_issue(title, body) if token is None else file_issue_api(token, title, body):
                unfiled.pop(title)
    if unfiled:
        out = os.path.join(r, "regressed-%s.md" % args.night)
        with open(out, "w") as f:
            for title, body in unfiled.items():
                f.write("# %s\n\n%s\n\n" % (title, body))
        print("perf watch: %d dimensions not filed (no authenticated gh or keychain token): %s" % (len(unfiled), out))
        notify("%d regressed at %s: %s" % (len(unfiled), args.rev, out))
    return 1


if __name__ == "__main__":
    sys.exit(main())
