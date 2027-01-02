"""ci/checks.sh runs the gate's compile and lint commands on the entry merged onto main.

Of nine landing entries on 2027-01-02 07:00-08:45, four failed at
linux-build, linux-clippy, windows-clippy or msrv after 45 to 71 minutes in
the queue (m-498ea012). land-69d38d3c's branch compiled on its own and
failed only merged onto main (`missing field gain_db`), so the work
pipeline's checks step now runs ci/checks.sh: the gate's own argv for those
four steps, on the commit merged onto main as the gate's checkout merges it.
"""
from pathlib import Path
import os
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
CHECKS = ROOT / 'ci' / 'checks.sh'
LAND = ROOT / 'ci' / 'land.yaml'
WORK = ROOT / 'ci' / 'work.yaml'
GATE_STEPS = ('linux-build', 'linux-clippy', 'windows-clippy', 'msrv')


def gate_argv(step):
    """A gate step's argv after `bash ci/tools.sh run`, as ci/land.yaml writes it."""
    body = LAND.read_text().split(f'\n  {step}:\n', 1)[1]
    m = re.search(r'argv: \[([^\]]*)\]', body)
    argv = [a.strip() for a in m.group(1).split(',')]
    assert argv[:3] == ['bash', 'ci/tools.sh', 'run'], argv
    return argv[3:]


def checks_argv():
    """ci/checks.sh's STEPS, name to argv."""
    block = re.search(r'^STEPS=\(\n(.*?)^\)', CHECKS.read_text(), re.S | re.M).group(1)
    out = {}
    for line in block.splitlines():
        name, argv = line.strip().strip('"').split('|', 1)
        out[name] = argv.split()
    return out


class SameCommandsAsTheGate(unittest.TestCase):
    def test_each_check_is_the_gate_steps_argv(self):
        checks = checks_argv()
        self.assertEqual(list(checks), list(GATE_STEPS))
        for step in GATE_STEPS:
            with self.subTest(step=step):
                self.assertEqual(checks[step], gate_argv(step))

    def test_the_work_pipeline_runs_it_before_queueing(self):
        checks = WORK.read_text().split('\n  checks:\n', 1)[1]
        self.assertIn('bash ci/checks.sh', checks)
        # Not the branch-only clippy it replaces.
        self.assertNotIn('cargo clippy', checks)

    def test_the_checks_step_keeps_to_the_workers_disk(self):
        # work-c153e2b6: the work step's build (the image's cargo) plus
        # checks.sh's two toolchains and the Windows target hit the 16 GiB
        # quota mid windows-clippy, and f419a672 was refused for it.
        checks = WORK.read_text().split('\n  checks:\n', 1)[1]
        self.assertIn('CHECKS_PRUNE: "1"', checks)
        self.assertIn('CHECKS_TARGET: /src/stave/target/checks', checks)
        prune = checks.index('find "$CARGO_TARGET_DIR" -mindepth 1 -maxdepth 1')
        self.assertLess(prune, checks.index('bash ci/checks.sh'))
        for kept in ('ci-tools', 'cargo-home', 'checks'):
            self.assertIn(f'! -name {kept}', checks[prune:])
        # The changed packages' tests reuse linux-build's test binaries.
        self.assertIn('CARGO_TARGET_DIR=$CHECKS_TARGET bash ci/tools.sh run cargo test', checks)

    def test_agents_md_names_the_local_command(self):
        self.assertIn('ci/checks.sh', (ROOT / 'AGENTS.md').read_text())


def git(repo, *args):
    return subprocess.run(['git', '-C', str(repo), *args], check=True,
                          capture_output=True, text=True).stdout.strip()


FAKE_TOOLS = '''#!/usr/bin/env bash
# Records what ci/checks.sh asks for, on which tree; FAIL names a leg that fails.
set -eu
[ "$1" = run ] || exit 0
shift
echo "$(git rev-parse HEAD) $*" >> "$CHECKS_LOG"
echo "$CARGO_TARGET_DIR" >> "$CHECKS_LOG.dirs"
case "$*" in
  *--target*) mkdir -p "$CARGO_TARGET_DIR/x86_64-pc-windows-msvc" ;;
  *) mkdir -p "$CARGO_TARGET_DIR/debug" ;;
esac
for f in $FAIL; do case "$*" in *"$f"*) exit 1 ;; esac; done
'''


class OnTheMerge(unittest.TestCase):
    """ci/checks.sh in a scratch repository, ci/tools.sh replaced by a recorder."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        origin = self.tmp / 'origin.git'
        seed = self.tmp / 'seed'
        git(self.tmp, 'init', '-q', '--bare', '-b', 'main', str(origin))
        git(self.tmp, 'init', '-q', '-b', 'main', str(seed))
        (seed / 'ci').mkdir()
        shutil.copy(CHECKS, seed / 'ci' / 'checks.sh')
        (seed / 'ci' / 'tools.sh').write_text(FAKE_TOOLS)
        (seed / '.gitignore').write_text('target/\n')
        self.commit(seed, 'one', 'shared.txt', 'a\n')
        git(seed, 'push', '-q', str(origin), 'main')
        self.seed = seed
        self.work = self.tmp / 'work'
        git(self.tmp, 'clone', '-q', str(origin), str(self.work))
        git(self.work, 'switch', '-q', '-c', 'work/m-1')
        self.commit(self.work, 'the change', 'entry.txt', 'entry\n')
        self.entry = git(self.work, 'rev-parse', 'HEAD')
        self.log = self.tmp / 'log'

    def commit(self, repo, message, name, content):
        (Path(repo) / name).write_text(content)
        git(repo, 'add', '-A')
        git(repo, '-c', 'user.name=t', '-c', 'user.email=t@example.com',
            'commit', '-q', '-m', message)

    def advance_main(self, name='other.txt', content='other\n'):
        self.commit(self.seed, 'landed meanwhile', name, content)
        git(self.seed, 'push', '-q', str(self.tmp / 'origin.git'), 'main')
        return git(self.seed, 'rev-parse', 'HEAD')

    def run_checks(self, fail='', **extra):
        self.log.write_text('')
        Path(f'{self.log}.dirs').write_text('')
        env = {k: v for k, v in os.environ.items()
               if not k.startswith('GIT_') and k not in ('CARGO_TARGET_DIR', 'CHECKS_TARGET', 'CHECKS_PRUNE')}
        env.update(CHECKS_LOG=str(self.log), FAIL=fail, CI_TOOLS=str(self.tmp / 'tools'), **extra)
        return subprocess.run(['bash', 'ci/checks.sh'], cwd=self.work, env=env,
                              capture_output=True, text=True)

    def ran(self):
        return [l.split(' ', 1) for l in self.log.read_text().splitlines()]

    def test_the_four_gate_commands_run_on_the_entry_merged_onto_a_moved_main(self):
        main = self.advance_main()
        r = self.run_checks()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        ran = self.ran()
        self.assertEqual([a for _, a in ran], [' '.join(checks_argv()[s]) for s in GATE_STEPS])
        merged = {rev for rev, _ in ran}
        self.assertEqual(len(merged), 1)
        merged = merged.pop()
        self.assertEqual(git(self.work, 'rev-parse', f'{merged}^1'), main)
        self.assertEqual(git(self.work, 'rev-parse', f'{merged}^2'), self.entry)
        # And back on the branch it started on.
        self.assertEqual(git(self.work, 'symbolic-ref', '--short', 'HEAD'), 'work/m-1')
        self.assertEqual(git(self.work, 'rev-parse', 'HEAD'), self.entry)

    def dirs(self):
        return Path(f'{self.log}.dirs').read_text().split()

    def test_it_builds_in_its_own_directory_and_msrv_apart(self):
        r = self.run_checks()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        own = str(self.work / 'target' / 'checks')
        self.assertEqual(self.dirs(), [own, own, own, f'{own}/msrv'])
        # Kept for a warm rerun unless asked to prune.
        self.assertTrue((self.work / 'target/checks/x86_64-pc-windows-msvc').is_dir())
        self.assertTrue((self.work / 'target/checks/msrv').is_dir())

    def test_prune_drops_windows_and_msrv_output_and_keeps_the_linux_build(self):
        own = self.tmp / 'checks'
        r = self.run_checks(CHECKS_TARGET=str(own), CHECKS_PRUNE='1')
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.dirs(), [str(own)] * 3 + [f'{own}/msrv'])
        self.assertTrue((own / 'debug').is_dir())
        self.assertFalse((own / 'x86_64-pc-windows-msvc').exists())
        self.assertFalse((own / 'msrv').exists())

    def test_an_entry_on_main_is_checked_as_itself(self):
        r = self.run_checks()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual({rev for rev, _ in self.ran()}, {self.entry})

    def test_a_failing_leg_fails_and_the_rest_still_run(self):
        r = self.run_checks(fail='1.86.0')
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertEqual(len(self.ran()), 4)
        self.assertIn('fails the gate at: msrv', r.stderr)
        self.assertEqual(git(self.work, 'rev-parse', 'HEAD'), self.entry)

    def test_a_conflict_with_main_is_refused_before_building(self):
        self.commit(self.work, 'entry edits shared', 'shared.txt', 'entry\n')
        self.advance_main('shared.txt', 'main\n')
        r = self.run_checks()
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn('conflicts with main', r.stderr)
        self.assertIn('shared.txt', r.stderr)
        self.assertEqual(self.ran(), [])
        self.assertEqual(git(self.work, 'symbolic-ref', '--short', 'HEAD'), 'work/m-1')
        self.assertEqual(git(self.work, 'status', '--porcelain'), '')

    def test_uncommitted_changes_are_refused(self):
        (self.work / 'entry.txt').write_text('edited\n')
        r = self.run_checks()
        self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
        self.assertEqual(self.ran(), [])
        self.assertEqual((self.work / 'entry.txt').read_text(), 'edited\n')


if __name__ == '__main__':
    unittest.main()
