#!/usr/bin/env python3
"""The facts bitdepth.audio's trust pages say, read from the repositories.

    python3 scripts/site-facts.py [--plugins ../stave-plugins] [--board board.json] [-o site-facts.json]

Writes one JSON file that bitdepth.audio's `_build/trust_pages.py` turns
into /trust/, /changelog/, /roadmap/, the "Why it's safe to buy" blocks and
each plugin page's verification lead (Buyer trust 7/7, bitdepth-audio.work
m-b1a0c107). Nothing on those pages is written by hand.

Every claim carries an evidence link pinned to the commit that last changed
its source, and every claim is checked against that source: a sentence the
docs no longer say, a licence that changed or a DSP.md figure that moved
fails the script (exit 1) rather than publish a stale claim. What the
repositories can't prove is "coming", never "shipped":

- signing: shipped only when docs/ship/signing-audit.json (Buyer trust 2/7's
  audit) shows every macOS artifact signed, notarized and stapled;
- compatibility: shipped only when compat/matrix.json (Buyer trust 1/7)
  holds a recorded cell;
- file formats: shipped only when docs/quick-start.md documents them.

`--board` is `ctrl board bitdepth-audio.work --all` saved to a file: the
roadmap is the "Buyer trust n/7" threads, read from it (a snapshot, since
the board needs a ctrl token and the site is static). Without it the JSON
has no roadmap and the site's build refuses it.
"""
import argparse
import json
import pathlib
import re
import subprocess
import sys

STAVE_REPO = "https://github.com/bitdepth-audio/stave"
PLUGINS_REPO = "https://github.com/bitdepth-audio/stave-plugins"
SERIES = re.compile(r"^Buyer trust (\d+)/(\d+): (.*?)(?:\s+Owner ask\b.*)?$", re.S)

# Models a plugin uses (identifiers it imports from `stave::dsp`), the DSP.md
# ledger item that verifies each, and what that item says, quoted verbatim
# so the page can't paraphrase a figure wrong. A quote DSP.md no longer
# carries fails the script.
MODELS = [
    {"uses": ["PentodePair"], "name": "Pentode push-pull power stage", "ledger": "E3",
     "quote": "Plate curves and an EL34 pair against ngspice at 2.2e-7 and 8.6e-9"},
    {"uses": ["PushPull", "Triode"], "name": "Triode and push-pull tube stages", "ledger": "R15",
     "quote": "static transfers 1.6e-8 / 4.4e-8 / 1.7e-8 (EL34) normalised RMS"},
    {"uses": ["BucketBrigade"], "name": "Bucket-brigade delay (MN3007 family)", "ledger": "H1",
     "quote": "its 4th-order Sallen–Key filters against ngspice `.ac` at 1.7e-11 dB"},
    {"uses": ["Najnudel", "OptoCompressor"], "name": "Vactrol opto cell (VTL5C3)", "ledger": "E7",
     "quote": "VTL5C3 transfer curves 4.6% dark / 5.0% light adapted (budget 15.5%)"},
    {"uses": ["Network"], "name": "Neural Amp Modeler playback", "ledger": "M2",
     "quote": "against NAM 0.13's own export and forward pass"},
]

# Ways in and out of Bloom (Buyer trust 3/7 to 6/7). Each is shipped once
# docs/quick-start.md documents it (the probe), coming until then.
FORMATS = [
    {"id": "audio-import", "name": "Audio import: WAV, AIFF, FLAC, MP3, M4A", "probe": r"WAV, AIFF, FLAC, MP3,\s+M4A"},
    {"id": "stems", "name": "Export the mix and stems as 24-bit or 32-bit float WAV", "probe": r"The mixdown and/or stems"},
    {"id": "dawproject", "name": "DAWproject (.dawproject) open and save", "probe": r"\.dawproject", "series": 3},
    {"id": "ableton", "name": "Ableton Live set (.als) import", "probe": r"\.als\b", "series": 4},
    {"id": "midi-export", "name": "MIDI file export and a portable project folder", "probe": r"MIDI file", "series": 5},
    {"id": "presets", "name": "Preset and library import from other plugins", "probe": r"[Pp]reset import", "series": 6},
]


class Unsupported(Exception):
    """A claim its source no longer supports."""


def git(root, *args):
    return subprocess.check_output(["git", "-C", str(root), *args], text=True).strip()


def pin(root, base, path, line=None):
    """A GitHub URL for `path` at the commit that last changed it."""
    rev = git(root, "log", "-1", "--format=%H", "--", path)
    if not rev:
        raise Unsupported(f"{path}: not committed in {root}")
    return f"{base}/blob/{rev}/{path}" + (f"#L{line}" if line else "")


def find(root, path, pattern):
    """The 1-based line where `pattern` (a regex) starts in `path`, or Unsupported."""
    text = (pathlib.Path(root) / path).read_text()
    m = re.search(pattern, text)
    if not m:
        raise Unsupported(f"{path} no longer says /{pattern}/")
    return text.count("\n", 0, m.start()) + 1


def evidence(root, base, label, path, pattern):
    return {"label": label, "url": pin(root, base, path, find(root, path, pattern))}


def claims(stave, plugins):
    S = lambda label, path, pattern: evidence(stave, STAVE_REPO, label, path, pattern)
    qs = "docs/quick-start.md"
    out = [
        {"id": "recovery", "group": "work", "status": "shipped",
         "text": "Crash recovery journals unsaved work continuously; after a crash, Bloom offers it back.",
         "evidence": [S("Quick start: crash recovery", qs, r"unsaved work is journalled continuously"),
                      S("The journal (source)", "tools/bitdepth-daw/src/projects/recovery.rs", r"journalled to")]},
        {"id": "safe-mode", "group": "work", "status": "shipped",
         "text": "Plugin safe mode: a plugin that crashes Bloom while loading is turned off at the next launch; click it in the mixer to try it again.",
         "evidence": [S("Quick start: plugin safe mode", qs, r"Plugin safe mode:\*\* a plugin that crashes"),
                      S("Safe mode (source)", "tools/bitdepth-daw/src/safe_mode.rs", r".")]},
        {"id": "crash-reports", "group": "work", "status": "shipped",
         "text": "Crash reports are opt-in: Bloom asks first, and nothing is sent without your yes.",
         "evidence": [S("Quick start: feedback", qs, r"offers a crash report you can send us"),
                      S("Crash reports (source)", "tools/bitdepth-daw/src/crash.rs", r"Nothing is sent\s+//! without that yes")]},
        {"id": "no-drm", "group": "own", "status": "shipped",
         "text": "No iLok, no activation and no account check: Bloom and the plugins run offline, and their source shows it.",
         "evidence": [S("Bloom's source (GPLv3)", "tools/bitdepth-daw/Cargo.toml", r"GPL-3\.0"),
                      evidence(plugins, PLUGINS_REPO, "The plugins' source (MIT)", "LICENSE", r"MIT License")]},
        {"id": "bloom-gpl", "group": "vanish", "status": "shipped",
         "text": "Bloom is open source under GPLv3, on GitHub.",
         "evidence": [S("tools/bitdepth-daw/LICENSE", "tools/bitdepth-daw/LICENSE", r"GNU GENERAL PUBLIC LICENSE\s+Version 3")]},
        {"id": "stave-mit", "group": "vanish", "status": "shipped",
         "text": "The stave plugin framework is MIT-licensed, on GitHub.",
         "evidence": [S("stave LICENSE", "LICENSE", r"MIT License")]},
        {"id": "plugins-mit", "group": "vanish", "status": "shipped",
         "text": "Every Bitdepth plugin is MIT-licensed, on GitHub.",
         "evidence": [evidence(plugins, PLUGINS_REPO, "stave-plugins LICENSE", "LICENSE", r"MIT License")]},
        {"id": "hosting", "group": "setup", "status": "shipped",
         "text": "Bloom hosts VST3 and CLAP plugins, and Audio Units on macOS.",
         "evidence": [S("Bloom README", "tools/bitdepth-daw/README.md", r"VST3 and CLAP plugins, and Audio Units")]},
    ]
    out += [compatibility(stave)]
    out += signing(stave)
    return out


def compatibility(stave):
    # compat/matrix.json is every recorded cell, merged (compat/README.md);
    # the store exists before any host pass has recorded one.
    matrix = pathlib.Path(stave) / "compat" / "matrix.json"
    if matrix.exists() and json.loads(matrix.read_text()).get("cells"):
        return {"id": "compatibility", "group": "setup", "status": "shipped", "page": "/compatibility/",
                "text": "Every plugin's recorded passes in real DAWs, host by host.",
                "evidence": [{"label": "The recorded results", "url": f"{STAVE_REPO}/tree/{git(stave, 'log', '-1', '--format=%H', '--', 'compat')}/compat"}]}
    return {"id": "compatibility", "group": "setup", "status": "coming", "series": 1,
            "text": "A compatibility table from recorded passes in real DAWs (REAPER and Bloom first).",
            "evidence": []}


def signing(stave):
    audit = pathlib.Path(stave) / "docs/ship/signing-audit.json"
    out = []
    mac = [a for a in json.loads(audit.read_text())["artifacts"] if a["os"] == "macos"] if audit.exists() else []
    if mac and all(a.get("signed") and a.get("notarized") and a.get("stapled") for a in mac):
        out.append({"id": "macos-signed", "group": "signed", "status": "shipped",
                    "text": "Every macOS download is signed with Bitdepth's Developer ID, notarized by Apple and stapled.",
                    "evidence": [{"label": "The signing audit", "url": pin(stave, STAVE_REPO, "docs/ship/signing-audit.json")}]})
    else:
        out.append({"id": "macos-signed", "group": "signed", "status": "coming", "series": 2,
                    "text": "Developer ID signing, notarization and stapling for every macOS download, checked by an audit on each release.",
                    "evidence": []})
    workflow = ".github/workflows/bloom-dist.yml"
    if "STAVE_WIN_SIGN_CERT" not in (pathlib.Path(stave) / workflow).read_text():
        out.append({"id": "windows-unsigned", "group": "signed", "status": "caveat",
                    "text": "The Windows build isn't code-signed yet, so Windows SmartScreen warns the first time you run it.",
                    "evidence": [evidence(stave, STAVE_REPO, "The Windows build (no signing certificate)", workflow, r"windows-zip\.sh")]})
    return out


def formats(stave):
    out = []
    for f in FORMATS:
        try:
            line = find(stave, "docs/quick-start.md", f["probe"])
        except Unsupported:
            out.append({"id": f["id"], "name": f["name"], "status": "coming", "series": f.get("series"), "evidence": []})
            continue
        out.append({"id": f["id"], "name": f["name"], "status": "shipped",
                    "evidence": [{"label": "Quick start", "url": pin(stave, STAVE_REPO, "docs/quick-start.md", line)}]})
    return out


def ledger_item(dsp_md, item):
    """The line a finished DSP.md ledger item starts on, and its text (status lines included)."""
    lines = dsp_md.splitlines()
    for n, line in enumerate(lines, 1):
        if line.startswith(f"- [x] **{item}**"):
            rest = [line]
            for more in lines[n:]:
                if more.startswith(("- [", "#")):
                    break
                rest.append(more)
            return n, "\n".join(rest)
    raise Unsupported(f"DSP.md has no finished ledger item {item}")


def dsp_imports(src):
    """The identifiers a plugin's sources import from `stave::dsp`."""
    names = set()
    for f in sorted(pathlib.Path(src).rglob("*.rs")):
        for m in re.finditer(r"use\s+stave::dsp::([^;]+);", f.read_text(), re.S):
            names |= set(re.findall(r"\b[A-Z][A-Za-z0-9]+\b", m.group(1)))
    return names


def verification(stave, plugins):
    """Per plugin: the conformance suite, its own tests, and the verified models it uses."""
    dsp_md = (pathlib.Path(stave) / "DSP.md").read_text()
    out = {}
    for d in sorted((pathlib.Path(plugins) / "plugins").iterdir()):
        if not (d / "Cargo.toml").exists():
            continue
        slug = d.name
        tests = d / "tests"
        checks = tests / "checks.rs"
        rel = lambda p: str(p.relative_to(plugins))
        entry = {"conformance": None, "tests": 0, "test_files": [], "models": []}
        if checks.exists() and "plugin_checks!" in checks.read_text():
            entry["conformance"] = pin(plugins, PLUGINS_REPO, rel(checks))
        for f in sorted(tests.glob("*.rs")) if tests.exists() else []:
            if f.name == "checks.rs":
                continue
            n = len(re.findall(r"#\[test\]", f.read_text()))
            if n:
                entry["tests"] += n
                entry["test_files"].append(f.name)
        if entry["test_files"]:
            entry["tests_url"] = f"{PLUGINS_REPO}/tree/{git(plugins, 'log', '-1', '--format=%H', '--', rel(tests))}/{rel(tests)}"
        used = dsp_imports(d / "src")
        for m in MODELS:
            if not used & set(m["uses"]):
                continue
            n, text = ledger_item(dsp_md, m["ledger"])
            if m["quote"] not in text:
                raise Unsupported(f"DSP.md {m['ledger']} no longer says {m['quote']!r}")
            entry["models"].append({"name": m["name"], "ledger": m["ledger"], "quote": m["quote"],
                                    "url": pin(stave, STAVE_REPO, "DSP.md", n)})
        out[slug] = entry
    return out


def blocks(text):
    """A release note's body as blocks: dated headings, list items, paragraphs."""
    out = []
    for line in text.splitlines():
        if not line.strip():
            continue
        if re.fullmatch(r"\d{4}-\d{2}-\d{2}", line.strip()):
            out.append({"type": "date", "text": line.strip()})
        elif line.startswith("- "):
            out.append({"type": "item", "text": line[2:].strip()})
        elif line.startswith("  ") and out and out[-1]["type"] == "item":
            out[-1]["text"] += " " + line.strip()
        else:
            out.append({"type": "para", "text": line.strip()})
    return out


def changelog(stave):
    """releases/*.md: Bloom's first (buyers read about Bloom), then stave's, newest first."""
    out = []
    files = sorted((pathlib.Path(stave) / "releases").glob("*.md"))
    def order(p):
        product = "bloom" if p.stem.startswith("bloom-") else "stave"
        version = tuple(int(x) for x in re.findall(r"\d+", p.stem))
        return (product != "bloom", tuple(-v for v in version))
    for p in sorted(files, key=order):
        title, _, body = p.read_text().partition("\n")
        tag = p.stem if p.stem.startswith("v") else None
        date = git(stave, "log", "-1", "--format=%as", f"refs/tags/{tag}") if tag and git(stave, "tag", "-l", tag) else None
        out.append({"product": "Bloom" if p.stem.startswith("bloom-") else "stave", "file": p.name,
                    "title": title.strip(), "date": date, "blocks": blocks(body),
                    "url": pin(stave, STAVE_REPO, f"releases/{p.name}")})
    return out


def roadmap(board):
    """The "Buyer trust n/7" threads: each one's outcome and where it stands."""
    messages = json.loads(pathlib.Path(board).read_text())
    roots = {}
    for m in messages:
        if m["message"].get("references"):
            continue
        s = SERIES.match(m["message"]["text"].split("\n", 1)[0])
        if s:
            roots[m["ref"]] = {"n": int(s[1]), "of": int(s[2]), "outcome": s[3].strip(), "tags": set()}
    for m in messages:
        for r in m["message"].get("references") or []:
            if r in roots:
                roots[r]["tags"] |= set(m["message"].get("tags") or [])
    def state(tags):
        if "done" in tags:
            return "done"
        if "approved" in tags:
            return "in progress"
        if "design" in tags:
            return "designed"
        return "planned"
    items = sorted(roots.values(), key=lambda r: r["n"])
    return {"series": "Buyer trust", "snapshot": max(m["at"] for m in messages)[:10],
            "items": [{"n": r["n"], "of": r["of"], "outcome": r["outcome"], "state": state(r["tags"])} for r in items]}


def facts(stave, plugins, board=None):
    out = {
        "generated": {"stave": git(stave, "rev-parse", "HEAD"), "stave_plugins": git(plugins, "rev-parse", "HEAD")},
        "claims": claims(stave, plugins),
        "formats": formats(stave),
        "verification": verification(stave, plugins),
        # The stave-plugins landing gate runs every plugin's tests, checks.rs included.
        "plugin_gate": evidence(stave, STAVE_REPO, "The stave-plugins landing gate", "ci/stave-plugins/land.yaml",
                                r"cargo, nextest, run, --workspace"),
        "changelog": changelog(stave),
    }
    if board:
        out["roadmap"] = roadmap(board)
    return out


def main():
    root = pathlib.Path(__file__).resolve().parents[1]
    args = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    args.add_argument("--plugins", default=str(root.parent / "stave-plugins"))
    args.add_argument("--board")
    args.add_argument("-o", "--output", default="-")
    a = args.parse_args()
    try:
        out = facts(root, pathlib.Path(a.plugins), a.board)
    except Unsupported as gone:
        sys.exit(f"site-facts: {gone}")
    text = json.dumps(out, indent=1, ensure_ascii=False) + "\n"
    if a.output == "-":
        sys.stdout.write(text)
    else:
        pathlib.Path(a.output).write_text(text)


if __name__ == "__main__":
    main()
