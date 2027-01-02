#!/usr/bin/env python3
"""After a host pass (ci/host-pass.yaml): a work thread on
bitdepth-audio.work, tagged `work` and `compat-fail`, for each failure the
run recorded that no open `compat-fail` thread already names
(bitdepth-audio.work m-b1a0c101, phase e).

    scripts/host-pass/threads.py --run ctrl:run/… --commit REV [--root compat] [--dry-run]

A cell is covered while an open `compat-fail` thread's first message names
its result file: `results/<host>/<os>/<format>/<plugin>.json`, with
`{clap,vst3}` alternatives, or a directory of results ending in `/` (as
the threads filed by hand do). A thread is open until a message on it
carries `done`. The rest are grouped by what failed: one thread per
plugin, host, OS and first failing step (its formats together), and one
for the whole host and OS when WIDE plugins or more fail the same step
there, since that is the host's failure, not theirs. At most MAX_THREADS
threads a run; past that the last one lists what is left. Each thread
lists its cells with their result files, each failing step's message and
the evidence, linked at the commit that recorded them.
"""
import argparse
import importlib.util
import itertools
import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
_spec = importlib.util.spec_from_file_location('compat', ROOT / 'scripts' / 'compat.py')
compat = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(compat)

BOARD = 'bitdepth-audio.work'
ORG = 'cmd-ctrl'
TAGS = ('work', 'compat-fail')
THREAD = 'bitdepth-audio.work m-b1a0c101'
REPO = 'https://github.com/bitdepth-audio/stave'
WIDE = 4
MAX_THREADS = 6
HOST_NAMES = {'reaper': 'REAPER', 'bloom': 'Bloom', 'live': 'Ableton Live',
              'logic': 'Logic Pro', 'bitwig': 'Bitwig Studio', 'fl-studio': 'FL Studio'}
OS_NAMES = {'linux': 'Linux', 'macos': 'macOS', 'windows': 'Windows'}
RESULT_PATH = re.compile(r'results/[a-z0-9{},./-]+')


def ctrl(*args, stdin=None):
    out = subprocess.run(['ctrl', *args], input=stdin, capture_output=True, text=True)
    if out.returncode != 0:
        raise RuntimeError(f'ctrl {args[0]}: {out.stderr.strip()[:300]}')
    return out.stdout


def expand(pattern):
    """A path as a thread writes it, `{a,b}` alternatives expanded."""
    parts = re.split(r'\{([^{}]*)\}', pattern)
    choices = [[p] if i % 2 == 0 else p.split(',') for i, p in enumerate(parts)]
    return [''.join(c) for c in itertools.product(*choices)]


def named(text):
    """The result files and result directories a thread's text names."""
    paths = set()
    for m in RESULT_PATH.findall(text):
        paths.update(p.rstrip('.,') if not p.endswith('/') else p for p in expand(m))
    return paths


def covers(paths, rel):
    return any(rel == p or (p.endswith('/') and rel.startswith(p)) for p in paths)


def result_path(r):
    return f'results/{r["host"]}/{r["os"]}/{r["format"]}/{r["plugin"]}.json'


def first_failure(r):
    return next(s for s in r['steps'] if s['result'] == 'fail')


def failures(results, run):
    """The cells this run recorded as failing, and the step each failed first."""
    return [(r, first_failure(r)) for r in results
            if r['run'] == run and r['result'] == 'fail']


def open_threads(read=None):
    """The open `compat-fail` threads: ref and first message's text."""
    read = read or (lambda *a: json.loads(ctrl('board', BOARD, '--org', ORG, '--all', *a)))
    out = []
    for m in read('--tag', 'compat-fail'):
        if m.get('thread'):
            continue
        thread = read('--thread', m['ref'])
        if not any('done' in t['message'].get('tags', []) for t in thread):
            out.append((m['ref'], m['message']['text']))
    return out


def groups(cells):
    """Failures grouped as threads: (host, os, step, plugin or None) -> cells."""
    by_step = {}
    for r, s in cells:
        by_step.setdefault((r['host'], r['os'], s['step']), []).append((r, s))
    out = {}
    for (host, os_, step), cs in sorted(by_step.items()):
        plugins = sorted({r['plugin'] for r, _ in cs})
        if len(plugins) >= WIDE:
            out[(host, os_, step, None)] = cs
        else:
            for p in plugins:
                out[(host, os_, step, p)] = [c for c in cs if c[0]['plugin'] == p]
    return out


def title(key, cells):
    host, os_, step, plugin = key
    where = f'{HOST_NAMES.get(host, host)} on {OS_NAMES.get(os_, os_)}'
    formats = ' and '.join(sorted({r['format'].upper() for r, _ in cells}))
    if plugin is None:
        n = len({r['plugin'] for r, _ in cells})
        return f'**{n} plugins fail `{step}` in {where}** ({formats})'
    return f'**{plugin.capitalize()} fails `{step}` in {where}** ({formats})'


def body(key, cells, run, commit):
    host, os_, step, plugin = key
    r0 = cells[0][0]
    lines = [
        f'Host pass failure: {title(key, cells)}. Recorded by {run} (ci/host-pass.yaml, '
        f'the host pass of {THREAD}) at stave {commit[:10]}: {HOST_NAMES.get(host, host)} '
        f'{r0["host_version"]}, {r0["os_version"]}, stave-plugins {r0["plugin_version"][:10]}.',
        '',
        'Cells:',
    ]
    for r, s in sorted(cells, key=lambda c: (c[0]['plugin'], c[0]['format'])):
        rel = result_path(r)
        evidence = ', '.join(f'[{Path(e).name}]({REPO}/blob/{commit}/compat/{e})'
                             for e in r['evidence']) or 'none'
        message = s['message'].strip().replace('\n', ' ')[:300] or '(no message)'
        lines.append(f'- compat/{rel}: `{step}`: {message} Evidence: {evidence}.')
    lines += [
        '',
        f'Done when: the host pass records these cells passing `{step}` '
        f'(`ctrl pipeline ci/host-pass.yaml --rev <stave commit> --follow`), '
        'or the cause is another thread\'s and this one says which.',
        '',
        'Posted by ci/host-pass.yaml (scripts/host-pass/threads.py), no model. '
        'This thread stands for its cells until it is done; a later pass files no second one.',
    ]
    return '\n'.join(lines)


def plan(results, run, commit, threads):
    """The threads to post: (key, text), the last listing any left past
    MAX_THREADS; and the cells already covered, as (path, thread)."""
    named_by = [(ref, named(text)) for ref, text in threads]
    fresh, covered = [], []
    for r, s in failures(results, run):
        rel = result_path(r)
        by = next((ref for ref, paths in named_by if covers(paths, rel)), None)
        if by:
            covered.append((rel, by))
        else:
            fresh.append((r, s))
    posts = [(key, body(key, cs, run, commit)) for key, cs in groups(fresh).items()]
    if len(posts) > MAX_THREADS:
        kept, rest = posts[:MAX_THREADS - 1], posts[MAX_THREADS - 1:]
        text = '\n\n'.join(
            [f'Host pass failures: **{len(rest)} more failures** past the {MAX_THREADS - 1} '
             'threads this pass filed. Split them into threads of their own as you take them.']
            + [t for _, t in rest])
        posts = kept + [(None, text)]
    return posts, covered


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    p.add_argument('--run', required=True, help='the run that recorded the cells (ctrl:run/…)')
    p.add_argument('--commit', required=True, help='the stave commit holding them')
    p.add_argument('--root', type=Path, default=ROOT / 'compat')
    p.add_argument('--dry-run', action='store_true', help='print, post nothing')
    a = p.parse_args(argv)
    results, problems = compat.load(a.root)
    if problems:
        sys.exit('threads: ' + '; '.join(problems[:5]))
    posts, covered = plan(results, a.run, a.commit, open_threads())
    for rel, ref in covered:
        print(f'{rel}: covered by {ref}')
    for key, text in posts:
        if a.dry_run:
            print(f'--- would post ({", ".join(TAGS)}):\n{text}\n')
            continue
        tags = [x for t in TAGS for x in ('--tag', t)]
        print(ctrl('post', BOARD, '-', *tags, '--org', ORG, stdin=text))
    print(f'threads: {len(posts)} posted, {len(covered)} cells already covered')
    return 0


if __name__ == '__main__':
    sys.exit(main())
