"""A landing that cannot fast-forward main fails first, not after the gate.

The `land` step only fast-forwards. A commit whose base main has left
(another entry landed while it waited) built and tested for 20+ minutes,
then failed at the push, and ctrl queued it again with the same commit
(land-57c3dc70 and land-a5e1b487, 2026-12-21: the land queue stalled behind
them). scripts/check-fast-forward.sh fails such a commit in seconds, and
ci/land.yaml's cargo steps wait for it.
"""
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
CHECK = ROOT / 'scripts' / 'check-fast-forward.sh'
GATE = ROOT / 'ci' / 'land.yaml'


def git(repo, *args):
    return subprocess.run(['git', '-C', str(repo), *args], check=True,
                          capture_output=True, text=True).stdout.strip()


class FastForwardCheck(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.origin = self.tmp / 'origin.git'
        seed = self.tmp / 'seed'
        git(self.tmp, 'init', '-q', '--bare', '-b', 'main', str(self.origin))
        git(self.tmp, 'init', '-q', '-b', 'main', str(seed))
        self.commit(seed, 'one')
        git(seed, 'push', '-q', str(self.origin), 'main')
        # The gate's checkout: a clone, detached at the entry's commit.
        self.checkout = self.tmp / 'checkout'
        git(self.tmp, 'clone', '-q', str(self.origin), str(self.checkout))
        self.commit(self.checkout, 'the change')
        git(self.checkout, 'checkout', '-q', '--detach')

    def commit(self, repo, message):
        git(repo, '-c', 'user.name=t', '-c', 'user.email=t@example.com',
            'commit', '-q', '--allow-empty', '-m', message)

    def advance_main(self):
        """Another entry lands: origin's main moves past the checkout's base."""
        other = self.tmp / 'other'
        git(self.tmp, 'clone', '-q', str(self.origin), str(other))
        self.commit(other, 'landed meanwhile')
        git(other, 'push', '-q', 'origin', 'main')

    def run_check(self):
        return subprocess.run([str(CHECK), str(self.checkout)],
                              capture_output=True, text=True)

    def test_a_commit_on_main_passes(self):
        r = self.run_check()
        self.assertEqual(r.returncode, 0, r.stderr)

    def test_a_commit_main_has_left_fails_against_the_fresh_main(self):
        # The checkout's own origin/main still says it can land: the check
        # asks the repository.
        self.advance_main()
        r = self.run_check()
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn('not a fast-forward', r.stderr)

    def test_an_unreachable_repository_does_not_fail_the_gate(self):
        # No answer from GitHub: the checkout's origin/main decides, and
        # `land` stays the final word.
        git(self.checkout, 'remote', 'set-url', 'origin', str(self.tmp / 'gone.git'))
        r = self.run_check()
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('could not fetch', r.stderr)


class Gate(unittest.TestCase):
    def steps(self):
        text = GATE.read_text().split('\nsteps:\n', 1)[1]
        out, name = {}, None
        for line in text.splitlines():
            m = re.match(r'^  ([a-z][a-z0-9-]*):\s*$', line)
            if m:
                name = m.group(1)
                out[name] = []
            elif name:
                out[name].append(line)
        return {k: '\n'.join(v) for k, v in out.items()}

    @staticmethod
    def needs(body):
        m = re.search(r'^\s*needs: \[([^\]]*)\]', body, re.M)
        return [n.strip() for n in m.group(1).split(',')] if m else []

    def test_the_build_waits_for_the_fast_forward_check(self):
        steps = self.steps()
        self.assertIn('scripts/check-fast-forward.sh', steps['fast-forward'])
        # Every cargo step needs `tools`, so nothing is built for a commit
        # that cannot land.
        self.assertIn('fast-forward', self.needs(steps['tools']))
        self.assertIn('fast-forward', self.needs(steps['land']))


if __name__ == '__main__':
    unittest.main()
