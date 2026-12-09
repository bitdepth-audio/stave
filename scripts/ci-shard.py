#!/usr/bin/env python3
"""One test shard's share of a cargo package selection.

    scripts/ci-shard.py GROUP SELECTION...

SELECTION is what scripts/affected.sh chose: `--workspace`, or `-p a -p b`.
Prints the part of it that GROUP owns, as cargo flags; nothing when the
selection holds none of the group's packages (the shard then has no work).

A shard builds only its own packages and what they depend on, so the test
jobs split the compile as well as the tests: sharding by test hash made
every shard build every test binary of the workspace before running a
third of them.

The groups are disjoint and `rest` is every package no other group names,
so a new crate is tested without being listed here.
"""
import sys

GROUPS = {
    # The DSP conformance suites: the costliest tests.
    'suites': ['stave-test'],
    'dsp': ['stave-dsp', 'stave-measure'],
    # Bloom and its engine crates.
    'bloom': [
        'bitdepth-capture', 'bitdepth-capture-cli', 'bitdepth-coreaudio', 'bitdepth-daw',
        'bitdepth-engine', 'bitdepth-midi', 'bitdepth-plugins', 'bitdepth-update', 'bloom-mcp',
    ],
    # The one other package on the window stack (eframe, wgpu, winit): five
    # times the dependencies of anything left in `rest`. With the editor
    # crate it hosts: a group's doctest call needs a package with a library.
    'play': ['bitdepth-editor', 'stave-play'],
}
REST = 'rest'
NAMED = sorted(p for packages in GROUPS.values() for p in packages)


def share(group, selection):
    """The cargo flags for `group`'s part of `selection` (a list of flags)."""
    if group != REST and group not in GROUPS:
        raise SystemExit(f'ci-shard: no group {group!r} (have {", ".join([*GROUPS, REST])})')
    if selection == ['--workspace']:
        if group == REST:
            return ['--workspace'] + [f for p in NAMED for f in ('--exclude', p)]
        return [f for p in GROUPS[group] for f in ('-p', p)]
    if len(selection) % 2 or any(flag != '-p' for flag in selection[::2]):
        raise SystemExit(f'ci-shard: expected --workspace or -p NAME pairs, got {selection}')
    chosen = selection[1::2]
    mine = [p for p in chosen if (p not in NAMED if group == REST else p in GROUPS[group])]
    return [f for p in mine for f in ('-p', p)]


if __name__ == '__main__':
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    print(' '.join(share(sys.argv[1], sys.argv[2:])))
