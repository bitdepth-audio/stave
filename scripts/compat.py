#!/usr/bin/env python3
"""The compatibility store (compat/, FRAMEWORK.md F-DAW): one result per
plugin x host x OS x format, written by the host-pass pipeline
(ci/host-pass.yaml), and compat/matrix.json, the table merged from them
that bitdepth.audio's /compatibility page reads.

    scripts/compat.py merge [--root compat]   # regenerate matrix.json
    scripts/compat.py check [--root compat]   # what check-compat.sh gates
    scripts/compat.py summary [--root compat] # the tallies and what failed, to read

A result is data a run produced, never typed: it names the ctrl run that
recorded it, a pass holds every step passed, and matrix.json must be
exactly what `merge` makes of results/. Evidence (a host log, the diff,
the residual) sits under evidence/ beside it, at most 200 KB a cell.
compat/README.md is the schema.
"""
import argparse
import json
from pathlib import Path
import re
import sys

SCHEMA = 1
HOSTS = ('reaper', 'bloom', 'live', 'logic', 'bitwig', 'fl-studio')
OSES = ('linux', 'macos', 'windows')
FORMATS = ('clap', 'vst3', 'au')
# The host pass's steps, in the order a driver runs them.
STEPS = ('scan', 'instantiate', 'editor', 'automate', 'state', 'bounce',
         'unload')
RESULTS = ('pass', 'fail', 'untested')
STEP_RESULTS = ('pass', 'fail', 'skipped')
EVIDENCE_CAP = 200 * 1024
SLUG = re.compile(r'^[a-z0-9][a-z0-9-]*$')
RUN = re.compile(r'^ctrl:run/[A-Za-z0-9][A-Za-z0-9/._-]*$')
DATE = re.compile(r'^\d{4}-\d{2}-\d{2}$')
REQUIRED = ('schema', 'plugin', 'plugin_version', 'host', 'host_version',
            'os', 'os_version', 'format', 'result', 'steps', 'run', 'date',
            'evidence')


def dumps(value):
    return json.dumps(value, indent=1, sort_keys=True, ensure_ascii=False) + '\n'


def result_files(root):
    results = root / 'results'
    return sorted(results.rglob('*.json')) if results.is_dir() else []


def check_steps(steps, where):
    """Problems with a list of steps."""
    problems = []
    if not isinstance(steps, list):
        return [f'{where}: steps is not a list']
    names = []
    for i, s in enumerate(steps):
        at = f'{where}: steps[{i}]'
        if not isinstance(s, dict):
            problems.append(f'{at} is not an object')
            continue
        if s.get('step') not in STEPS:
            problems.append(f'{at}: step {s.get("step")!r} is not one of {", ".join(STEPS)}')
        if s.get('result') not in STEP_RESULTS:
            problems.append(f'{at}: result {s.get("result")!r} is not one of {", ".join(STEP_RESULTS)}')
        ms = s.get('ms')
        if not isinstance(ms, int) or isinstance(ms, bool) or ms < 0:
            problems.append(f'{at}: ms {ms!r} is not a whole number of milliseconds')
        if not isinstance(s.get('message', ''), str):
            problems.append(f'{at}: message is not text')
        names.append(s.get('step'))
    known = [n for n in names if n in STEPS]
    if known != sorted(known, key=STEPS.index) or len(set(known)) != len(known):
        problems.append(f'{where}: steps are not in the pass order, each once ({", ".join(STEPS)})')
    return problems


def verdict(steps):
    """pass, fail or None (steps missing), from the steps."""
    if any(s.get('result') == 'fail' for s in steps):
        return 'fail'
    if [s.get('step') for s in steps] == list(STEPS) and all(
            s.get('result') == 'pass' for s in steps):
        return 'pass'
    return None


def check_result(root, path, r):
    """Problems with one result file."""
    rel = path.relative_to(root).as_posix()
    if not isinstance(r, dict):
        return [f'{rel}: not an object']
    problems = [f'{rel}: no {k}' for k in REQUIRED if k not in r]
    if problems:
        return problems
    if r['schema'] != SCHEMA:
        problems.append(f'{rel}: schema {r["schema"]!r}, this check reads {SCHEMA}')
    for key, allowed in (('host', HOSTS), ('os', OSES), ('format', FORMATS),
                         ('result', RESULTS)):
        if r[key] not in allowed:
            problems.append(f'{rel}: {key} {r[key]!r} is not one of {", ".join(allowed)}')
    if not isinstance(r['plugin'], str) or not SLUG.match(r['plugin']):
        problems.append(f'{rel}: plugin {r["plugin"]!r} is not a lower-case slug')
    if r['format'] == 'au' and r['os'] != 'macos':
        problems.append(f'{rel}: an Audio Unit runs on macOS only')
    want = f'results/{r["host"]}/{r["os"]}/{r["format"]}/{r["plugin"]}.json'
    if rel != want:
        problems.append(f'{rel}: its fields put it at {want}')
    for key in ('plugin_version', 'host_version', 'os_version'):
        if not isinstance(r[key], str) or (r['result'] != 'untested' and not r[key]):
            problems.append(f'{rel}: {key} is not given')
    if not isinstance(r['run'], str) or not RUN.match(r['run']):
        problems.append(f'{rel}: run {r["run"]!r} is not the ctrl run that recorded it '
                        '(a result is never written by hand)')
    if not isinstance(r['date'], str) or not DATE.match(r['date']):
        problems.append(f'{rel}: date {r["date"]!r} is not YYYY-MM-DD')
    problems += check_steps(r['steps'], rel)
    for i, a in enumerate(r.get('attempts', [])):
        if not isinstance(a, dict) or a.get('result') not in ('pass', 'fail'):
            problems.append(f'{rel}: attempts[{i}] is not an earlier pass or fail')
        else:
            problems += check_steps(a.get('steps'), f'{rel}: attempts[{i}]')
    if problems:
        return problems
    found = verdict(r['steps'])
    if r['result'] == 'untested':
        if not isinstance(r.get('reason'), str) or not r['reason'].strip():
            problems.append(f'{rel}: untested without a reason')
        if found is not None:
            problems.append(f'{rel}: untested, but its steps say {found}')
    elif found != r['result']:
        problems.append(f'{rel}: result {r["result"]}, but its steps say '
                        f'{found or "not every step ran"}')
    problems += check_evidence(root, rel, r)
    return problems


def evidence_dir(r):
    return f'evidence/{r["host"]}/{r["os"]}/{r["format"]}/{r["plugin"]}/'


def check_evidence(root, rel, r):
    problems = []
    if not isinstance(r['evidence'], list):
        return [f'{rel}: evidence is not a list']
    total = 0
    for e in r['evidence']:
        if not isinstance(e, str) or not e.startswith(evidence_dir(r)) or '..' in e.split('/'):
            problems.append(f'{rel}: evidence {e!r} is not under {evidence_dir(r)}')
            continue
        f = root / e
        if not f.is_file():
            problems.append(f'{rel}: evidence {e} is missing')
            continue
        total += f.stat().st_size
    if total > EVIDENCE_CAP:
        problems.append(f'{rel}: {total} bytes of evidence, over the {EVIDENCE_CAP}-byte cap')
    if r['result'] == 'fail' and not r['evidence']:
        problems.append(f'{rel}: a failure without evidence')
    return problems


def cell(r):
    """A result as the matrix holds it."""
    c = {k: r[k] for k in ('plugin', 'host', 'os', 'format', 'result',
                            'plugin_version', 'host_version', 'os_version',
                            'run', 'date', 'evidence')}
    if r['result'] == 'fail':
        c['failed_step'] = next(s['step'] for s in r['steps'] if s['result'] == 'fail')
    if r['result'] == 'untested':
        c['reason'] = r['reason']
    return c


def load(root):
    """Every result, and the problems found reading them."""
    results, problems = [], []
    for path in result_files(root):
        rel = path.relative_to(root).as_posix()
        try:
            r = json.loads(path.read_text(encoding='utf-8'))
        except (ValueError, UnicodeDecodeError) as e:
            problems.append(f'{rel}: not JSON: {e}')
            continue
        found = check_result(root, path, r)
        problems += found
        if not found:
            results.append(r)
    return results, problems


def matrix(results):
    cells = sorted((cell(r) for r in results),
                   key=lambda c: (c['plugin'], c['host'], c['os'], c['format']))
    return {'schema': SCHEMA, 'steps': list(STEPS), 'cells': cells}


def merge(root):
    results, problems = load(root)
    if problems:
        return problems
    (root / 'matrix.json').write_text(dumps(matrix(results)), encoding='utf-8')
    return []


def check(root):
    results, problems = load(root)
    referenced = {e for r in results for e in r['evidence']}
    evidence = root / 'evidence'
    if evidence.is_dir():
        for f in sorted(p for p in evidence.rglob('*') if p.is_file()):
            rel = f.relative_to(root).as_posix()
            if rel not in referenced:
                problems.append(f'{rel}: evidence no result names')
    stray = [p for p in root.iterdir() if p.name not in
             ('README.md', 'matrix.json', 'results', 'evidence')] if root.is_dir() else []
    problems += [f'{p.relative_to(root).as_posix()}: not part of the store' for p in stray]
    m = root / 'matrix.json'
    if not m.is_file():
        problems.append('matrix.json is missing (scripts/compat.py merge)')
    elif not problems and m.read_text(encoding='utf-8') != dumps(matrix(results)):
        problems.append('matrix.json is not what results/ merges to: it is generated, '
                        'never edited (scripts/compat.py merge)')
    return problems


def summary(results):
    """Lines a person reads: each host x OS x format's tally, then every
    cell that did not pass and why."""
    tally = {}
    for r in results:
        key = f'{r["host"]} {r["os"]} {r["format"]}'
        tally.setdefault(key, {}).setdefault(r['result'], 0)
        tally[key][r['result']] += 1
    lines = [f'{key}: ' + ', '.join(f'{n} {k}' for k, n in sorted(t.items()))
             for key, t in sorted(tally.items())]
    for r in sorted(results, key=lambda r: (r['host'], r['os'], r['format'], r['plugin'])):
        if r['result'] == 'fail':
            s = next(s for s in r['steps'] if s['result'] == 'fail')
            lines.append(f'- {r["plugin"]} ({r["host"]} {r["os"]} {r["format"]}) fails '
                         f'{s["step"]}: {s["message"]}')
        elif r['result'] == 'untested':
            lines.append(f'- {r["plugin"]} ({r["host"]} {r["os"]} {r["format"]}) '
                         f'untested: {r["reason"]}')
    return lines


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    p.add_argument('command', choices=('merge', 'check', 'summary'))
    p.add_argument('--root', type=Path, default=Path(__file__).resolve().parents[1] / 'compat')
    a = p.parse_args(argv)
    if a.command == 'summary':
        results, problems = load(a.root)
        print('\n'.join(summary(results) or ['no results']))
        return 1 if problems else 0
    problems = merge(a.root) if a.command == 'merge' else check(a.root)
    for line in problems:
        print(f'compat: {line}', file=sys.stderr)
    if problems:
        return 1
    if a.command == 'check':
        n = len(result_files(a.root))
        print(f'compat: {n} result{"" if n == 1 else "s"}, matrix.json matches')
    return 0


if __name__ == '__main__':
    sys.exit(main())
