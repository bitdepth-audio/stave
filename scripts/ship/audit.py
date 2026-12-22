#!/usr/bin/env python3
"""What each shipped file really is: signed by whom, notarized, stapled.

    scripts/ship/audit.sh [--md FILE] [--json FILE] <artifact>...

An artifact is a .dmg, .pkg, .app, plugin bundle (.vst3, .clap,
.component), a Windows .zip or .exe, or a Linux .tar.gz. A .dmg is
mounted and a .pkg expanded, and every bundle inside is checked too, as a
stranger's Mac would check what it copies out. Each macOS item is asked
what Gatekeeper asks:

    codesign -dv --verbose=4   Developer ID, hardened runtime, timestamp
    spctl -a -vv --type ...    execute (.app), install (.pkg, plugin
                               bundles), open (.dmg)
    stapler validate           the notarization ticket travels with it
    pkgutil --check-signature  a .pkg's signer and notarization

Windows files are asked `osslsigncode verify` (it runs on Linux too);
Linux builds carry no signature, so they are only listed.

The verdict functions below take the tools' recorded output, so they are
tested on Linux (scripts/tests/test_ship_audit.py); only `collect` runs
the tools. Exit status 1 when any macOS item fails: not Developer ID, no
hardened runtime, no secure timestamp, refused by spctl, or no stapled
ticket. That is what the ship pipeline (ci/ship.yaml) enforces before it
hands over a file.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

BUNDLES = (".app", ".vst3", ".clap", ".component")
PE = (".exe", ".dll", ".vst3", ".clap")


def parse_codesign(text, status=0):
    """`codesign -dv --verbose=4` (its stderr) as facts."""
    if status != 0 or "not signed at all" in text:
        return {"signed": False, "authority": None, "team": None, "adhoc": False,
                "runtime": False, "timestamp": False, "ticket": False}
    authorities = re.findall(r"^Authority=(.+)$", text, re.M)
    flags = re.search(r"flags=0x[0-9a-f]+\(([^)]*)\)", text)
    flags = flags.group(1).split(",") if flags else []
    team = re.search(r"^TeamIdentifier=(.+)$", text, re.M)
    team = team.group(1).strip() if team else None
    return {
        "signed": True,
        "authority": authorities[0].strip() if authorities else None,
        "team": None if team in (None, "not set") else team,
        "adhoc": "adhoc" in flags or re.search(r"^Signature=adhoc$", text, re.M) is not None,
        "runtime": "runtime" in flags,
        # A secure timestamp is `Timestamp=`; `Signed Time=` is the
        # signer's own clock, which notarization refuses.
        "timestamp": re.search(r"^Timestamp=", text, re.M) is not None,
        "ticket": re.search(r"^Notarization Ticket=stapled$", text, re.M) is not None,
    }


def parse_spctl(text, status):
    """`spctl -a -vv` (its stderr and exit status): accepted, and on what grounds."""
    source = re.search(r"^source=(.+)$", text, re.M)
    return {"accepted": status == 0 and re.search(r": accepted$", text, re.M) is not None,
            "source": source.group(1).strip() if source else None}


def parse_stapler(text, status):
    """`xcrun stapler validate`: whether a ticket is stapled."""
    return status == 0 and "The validate action worked" in text


def parse_pkgutil(text, status):
    """`pkgutil --check-signature`: a flat package's signer and notarization."""
    signer = re.search(r"^\s*1\. (.+)$", text, re.M)
    return {
        "signed": status == 0 and "Status: signed" in text,
        "authority": signer.group(1).strip() if signer else None,
        "notarized": "Notarization: trusted by the Apple notary service" in text,
    }


def parse_osslsigncode(text, status):
    """`osslsigncode verify -in <file>`: Authenticode status, in words."""
    if status == 0 and "Signature verification: ok" in text:
        subject = re.search(r"Subject: (.+)$", text, re.M)
        return "signed" + (f" ({subject.group(1).strip()})" if subject else "")
    if "No signature found" in text:
        return "unsigned"
    return "signature invalid"


def mac_verdict(kind, sig, gate, stapled):
    """The problems of one macOS item (empty: it passes).

    kind is `code` (an app or plugin bundle), `dmg` or `pkg`. sig is
    parse_codesign's facts (parse_pkgutil's for a pkg), gate parse_spctl's.
    """
    problems = []
    if not sig["signed"]:
        problems.append("unsigned")
    elif kind != "pkg" and sig.get("adhoc"):
        problems.append("ad-hoc signed")
    elif not (sig.get("authority") or "").startswith("Developer ID"):
        problems.append(f"not Developer ID ({sig.get('authority') or 'no authority'})")
    if sig["signed"] and kind == "code" and not sig.get("runtime"):
        problems.append("no hardened runtime")
    if sig["signed"] and kind != "pkg" and not sig.get("timestamp"):
        problems.append("no secure timestamp")
    if not gate["accepted"]:
        problems.append(f"spctl rejects it ({gate['source'] or 'no source'})")
    elif gate["source"] != "Notarized Developer ID":
        problems.append(f"spctl accepts it as {gate['source']}, not notarized")
    if not stapled:
        problems.append("no stapled ticket")
    return problems


def mac_row(name, kind, sig, gate, stapled):
    problems = mac_verdict(kind, sig, gate, stapled)
    if not sig["signed"]:
        signature = "unsigned"
    elif sig.get("adhoc"):
        signature = "ad-hoc"
    else:
        signature = sig.get("authority") or "signed"
        if kind == "code":
            signature += ", runtime" if sig.get("runtime") else ", no runtime"
    return {
        "artifact": name,
        "platform": "macOS",
        "signature": signature,
        "gatekeeper": ("accepted: " if gate["accepted"] else "rejected: ") + (gate["source"] or "?"),
        "stapled": "yes" if stapled else "no",
        "pass": not problems,
        "problems": problems,
        "facts": {"signed": sig["signed"] and not sig.get("adhoc") and (sig.get("authority") or "").startswith("Developer ID"),
                  "notarized": gate["accepted"] and gate["source"] == "Notarized Developer ID",
                  "stapled": stapled},
    }


def other_row(name, platform, signature, problems=()):
    return {"artifact": name, "platform": platform, "signature": signature,
            "gatekeeper": "n/a", "stapled": "n/a", "pass": None, "problems": list(problems)}


def table(rows):
    """The rows as the markdown table posted on the thread."""
    out = ["| Artifact | Platform | Signature | Gatekeeper (spctl) | Stapled | Verdict |",
           "|---|---|---|---|---|---|"]
    for r in rows:
        verdict = {True: "pass", False: "**fail**: " + "; ".join(r["problems"]), None: "; ".join(r["problems"]) or "-"}[r["pass"]]
        out.append(f"| {r['artifact']} | {r['platform']} | {r['signature']} | {r['gatekeeper']} | {r['stapled']} | {verdict} |")
    return "\n".join(out) + "\n"


def evidence(rows):
    """The rows as docs/ship/signing-audit.json, which scripts/site-facts.py
    reads: bitdepth.audio says "notarized" only when every macOS item here
    is signed, notarized and stapled."""
    out = []
    for r in rows:
        facts = r.get("facts") or {}
        out.append({"name": r["artifact"], "os": r["platform"].lower(),
                    "signed": facts.get("signed", r["signature"].startswith("signed")),
                    "notarized": facts.get("notarized", False), "stapled": facts.get("stapled", False),
                    "pass": r["pass"], "problems": r["problems"]})
    return {"artifacts": out}


def failed(rows):
    return [r for r in rows if r["pass"] is False]


# Running the tools (macOS for everything but Windows and Linux files).

def tool(*argv):
    p = subprocess.run(argv, capture_output=True, text=True)
    return p.stdout + p.stderr, p.returncode


def spctl_type(path):
    if path.endswith(".pkg"):
        return ["--type", "install"]
    if path.endswith(".dmg"):
        return ["--type", "open", "--context", "context:primary-signature"]
    if path.endswith(".app"):
        return ["--type", "execute"]
    return ["--type", "install"]


def check_mac(path, label):
    gate = parse_spctl(*tool("spctl", "-a", "-vv", *spctl_type(path), path))
    stapled = parse_stapler(*tool("xcrun", "stapler", "validate", path))
    if path.endswith(".pkg"):
        return mac_row(label, "pkg", parse_pkgutil(*tool("pkgutil", "--check-signature", path)), gate, stapled)
    kind = "dmg" if path.endswith(".dmg") else "code"
    return mac_row(label, kind, parse_codesign(*tool("codesign", "-dv", "--verbose=4", path)), gate, stapled)


def bundles_in(root):
    """Every bundle under root, the ones inside an app included."""
    found = []
    for dirpath, dirnames, _ in os.walk(root):
        for d in list(dirnames):
            if d.endswith(BUNDLES):
                found.append(os.path.join(dirpath, d))
                if not d.endswith(".app"):
                    dirnames.remove(d)
    return sorted(found)


def collect(path):
    name = os.path.basename(path.rstrip("/"))
    if path.endswith((".dmg", ".pkg", *BUNDLES)) and sys.platform != "darwin":
        row = other_row(name, "macOS", "not checked", ["not checked: needs a Mac (codesign, spctl, stapler)"])
        row["pass"] = False
        return [row]
    if path.endswith(".dmg"):
        rows = [check_mac(path, name)]
        mount = tempfile.mkdtemp(prefix="audit-dmg.")
        subprocess.run(["hdiutil", "attach", "-nobrowse", "-readonly", "-mountpoint", mount, path], check=True, capture_output=True)
        try:
            for b in bundles_in(mount):
                rows.append(check_mac(b, f"{name} → {os.path.relpath(b, mount)}"))
        finally:
            subprocess.run(["hdiutil", "detach", mount], capture_output=True)
        return rows
    if path.endswith(".pkg"):
        rows = [check_mac(path, name)]
        root = tempfile.mkdtemp(prefix="audit-pkg.")
        out = os.path.join(root, "x")
        subprocess.run(["pkgutil", "--expand-full", path, out], check=True, capture_output=True)
        for b in bundles_in(out):
            rel = os.path.relpath(b, out)
            rows.append(check_mac(b, f"{name} → {rel.split('Payload/', 1)[-1]}"))
        shutil.rmtree(root, ignore_errors=True)
        return rows
    if path.endswith(BUNDLES):
        return [check_mac(path, name)] + [check_mac(b, f"{name} → {os.path.relpath(b, path)}") for b in bundles_in(path) if b != path]
    if path.endswith(".zip"):
        return windows_zip(path, name)
    if path.endswith(".exe"):
        return [other_row(name, "Windows", authenticode(path))]
    if path.endswith((".tar.gz", ".tgz")):
        with tarfile.open(path) as t:
            n = sum(1 for m in t.getmembers() if m.isfile())
        return [other_row(name, "Linux", "none (Linux builds carry no signature)", [f"{n} files"])]
    return [other_row(name, "?", "not checked", ["unknown artifact type"])]


def authenticode(path):
    if not shutil.which("osslsigncode"):
        return "not checked (no osslsigncode)"
    return parse_osslsigncode(*tool("osslsigncode", "verify", "-in", path))


def windows_zip(path, name):
    rows = []
    with tempfile.TemporaryDirectory(prefix="audit-zip.") as root:
        with zipfile.ZipFile(path) as z:
            members = [m for m in z.namelist() if m.lower().endswith(PE) and not m.endswith("/")]
            for m in members:
                z.extract(m, root)
                rows.append(other_row(f"{name} → {m}", "Windows", authenticode(os.path.join(root, m))))
    return rows or [other_row(name, "Windows", "not checked", ["no programs or plugins in the zip"])]


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("artifacts", nargs="+")
    ap.add_argument("--md", help="write the markdown table here")
    ap.add_argument("--json", help="write docs/ship/signing-audit.json's shape here")
    args = ap.parse_args(argv)
    rows = [r for a in args.artifacts for r in collect(a)]
    md = table(rows)
    sys.stdout.write(md)
    if args.md:
        with open(args.md, "w") as f:
            f.write(md)
    if args.json:
        with open(args.json, "w") as f:
            json.dump(evidence(rows), f, indent=1)
    bad = failed(rows)
    if bad:
        print(f"\n{len(bad)} macOS item(s) fail: a stranger's Mac warns or refuses them", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
