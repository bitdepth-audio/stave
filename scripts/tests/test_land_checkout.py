"""A landing puts its entry on main at checkout, so main moving cannot strand it.

The three landing gates (ci/land.yaml, ci/web/land.yaml,
ci/stave-plugins/land.yaml) checked out the entry's commit as it was and
`land` pushed that commit, which only fast-forwards. An entry queued
behind another one passed its gate, then could never land: land-web
finished e3d215e, 6dee069, db3fb78, d154d46 and 5cde801 `cannot-succeed`
in one hour (2026-12-22, m-cca8a75d). Now each `checkout` switches to
origin/main and merges the entry (`--ff`: an entry on main stays itself),
writes `commit=<HEAD>`, and `land` pushes that, so ctrl replays a
base-moved entry onto the new main itself (as ctrl's own ci/land.yaml
does). A conflict fails checkout, before anything is built.
"""
from pathlib import Path
import os
import re
import shutil
import subprocess
import tempfile
import textwrap
import unittest

ROOT = Path(__file__).resolve().parents[2]
GATES = {
    'stave': ROOT / 'ci' / 'land.yaml',
    'web': ROOT / 'ci' / 'web' / 'land.yaml',
    'stave-plugins': ROOT / 'ci' / 'stave-plugins' / 'land.yaml',
}
WORK = ROOT / 'ci' / 'work.yaml'


def git(repo, *args):
    return subprocess.run(['git', '-C', str(repo), *args], check=True,
                          capture_output=True, text=True).stdout.strip()


def steps(path):
    text = path.read_text().split('\nsteps:\n', 1)[1]
    out, name = {}, None
    for line in text.splitlines():
        m = re.match(r'^  ([a-z][a-z0-9-]*):\s*$', line)
        if m:
            name = m.group(1)
            out[name] = []
        elif name:
            out[name].append(line)
    return {k: '\n'.join(v) for k, v in out.items()}


def needs(body):
    m = re.search(r'^\s*needs: \[([^\]]*)\]', body, re.M)
    return [n.strip() for n in m.group(1).split(',')] if m else []


def checkout_script(path):
    """The `sh -eu -c` block scalar of a gate's checkout step."""
    lines = steps(path)['checkout'].splitlines()
    start = next(i for i, l in enumerate(lines) if l.strip() == '- |')
    indent = len(lines[start]) - len(lines[start].lstrip()) + 2
    body = []
    for line in lines[start + 1:]:
        if line.strip() and len(line) - len(line.lstrip()) < indent:
            break
        body.append(line)
    return textwrap.dedent('\n'.join(body)) + '\n'


class Checkout(unittest.TestCase):
    """Each gate's checkout script, run as the gate runs it."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.origin = self.tmp / 'origin.git'
        seed = self.tmp / 'seed'
        git(self.tmp, 'init', '-q', '--bare', '-b', 'main', str(self.origin))
        git(self.tmp, 'init', '-q', '-b', 'main', str(seed))
        self.commit(seed, 'one', 'shared.txt', 'a\n')
        git(seed, 'push', '-q', str(self.origin), 'main')
        # The entry: a branch off main, as a work run publishes it.
        work = self.tmp / 'work'
        git(self.tmp, 'clone', '-q', str(self.origin), str(work))
        self.commit(work, 'the change', 'entry.txt', 'entry\n')
        git(work, 'push', '-q', 'origin', 'HEAD:refs/heads/work/m-1')
        self.entry = git(work, 'rev-parse', 'HEAD')
        self.work = work

    def commit(self, repo, message, name, content):
        (Path(repo) / name).write_text(content)
        git(repo, 'add', name)
        git(repo, '-c', 'user.name=t', '-c', 'user.email=t@example.com',
            'commit', '-q', '-m', message)

    def advance_main(self, name='other.txt', content='other\n'):
        """Another entry lands while this one waits."""
        other = self.tmp / 'other'
        git(self.tmp, 'clone', '-q', str(self.origin), str(other))
        self.commit(other, 'landed meanwhile', name, content)
        git(other, 'push', '-q', 'origin', 'main')
        return git(other, 'rev-parse', 'HEAD')

    def run_checkout(self, gate, candidates=()):
        """The source checkout ctrl makes: remote heads fetched, detached at the entry."""
        checkout = self.tmp / f'checkout-{gate}'
        shutil.rmtree(checkout, ignore_errors=True)
        git(self.tmp, 'clone', '-q', str(self.origin), str(checkout))
        git(checkout, 'checkout', '-q', '--detach', candidates[0] if candidates else self.entry)
        output = self.tmp / f'output-{gate}'
        output.write_text('')
        env = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}
        env.update(CTRL_OUTPUT=str(output), GIT_CONFIG_NOSYSTEM='1',
                   CTRL_LANDING_CONFLICT_EXIT='42',
                   CTRL_LANDING_CANDIDATES=' '.join(candidates))
        r = subprocess.run(['sh', '-eu', '-c', checkout_script(GATES[gate])],
                           cwd=checkout, env=env, capture_output=True, text=True)
        outputs = dict(l.split('=', 1) for l in output.read_text().splitlines())
        return r, checkout, outputs

    def test_an_entry_on_main_lands_as_itself(self):
        for gate in GATES:
            with self.subTest(gate=gate):
                r, _, outputs = self.run_checkout(gate)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                self.assertEqual(outputs.get('commit'), self.entry)

    def test_a_base_moved_entry_is_replayed_onto_the_new_main(self):
        main = self.advance_main()
        for gate in GATES:
            with self.subTest(gate=gate):
                r, checkout, outputs = self.run_checkout(gate)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                commit = outputs['commit']
                self.assertEqual(git(checkout, 'rev-parse', 'HEAD'), commit)
                # A fast-forward of main that carries the entry.
                self.assertEqual(git(checkout, 'rev-parse', f'{commit}^1'), main)
                self.assertEqual(git(checkout, 'rev-parse', f'{commit}^2'), self.entry)
                self.assertTrue((checkout / 'entry.txt').exists())
                self.assertTrue((checkout / 'other.txt').exists())

    def test_a_conflict_fails_checkout_and_names_no_commit(self):
        self.commit(self.work, 'entry edits shared', 'shared.txt', 'entry\n')
        git(self.work, 'push', '-q', '-f', 'origin', 'HEAD:refs/heads/work/m-1')
        self.entry = git(self.work, 'rev-parse', 'HEAD')
        self.advance_main('shared.txt', 'main\n')
        for gate in GATES:
            with self.subTest(gate=gate):
                r, _, outputs = self.run_checkout(gate)
                self.assertNotEqual(r.returncode, 0, r.stdout + r.stderr)
                self.assertNotIn('commit', outputs)
                self.assertIn('shared.txt', r.stdout + r.stderr)
                self.assertIn('conflicts with main', r.stderr)


class Batch(Checkout):
    """stave's gate takes a batch of entries (m-498ea012), as ctrl's own does."""

    def entry_branch(self, name, path, content):
        """Another work run's entry, off the same main."""
        repo = self.tmp / name
        git(self.tmp, 'clone', '-q', str(self.origin), str(repo))
        self.commit(repo, name, path, content)
        git(repo, 'push', '-q', 'origin', f'HEAD:refs/heads/work/{name}')
        return git(repo, 'rev-parse', 'HEAD')

    def test_every_candidate_is_merged_onto_main_in_order(self):
        second = self.entry_branch('m-2', 'second.txt', 'second\n')
        main = self.advance_main()
        r, checkout, outputs = self.run_checkout('stave', [self.entry, second])
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(outputs['batch-results'], 'merged merged')
        head = outputs['commit']
        self.assertEqual(git(checkout, 'rev-parse', f'{head}^2'), second)
        first = git(checkout, 'rev-parse', f'{head}^1')
        self.assertEqual(git(checkout, 'rev-parse', f'{first}^1'), main)
        self.assertEqual(git(checkout, 'rev-parse', f'{first}^2'), self.entry)
        for f in ('entry.txt', 'second.txt', 'other.txt'):
            self.assertTrue((checkout / f).exists(), f)

    def test_a_conflicting_candidate_is_left_out_and_the_rest_land(self):
        clash = self.entry_branch('m-2', 'shared.txt', 'clash\n')
        self.advance_main('shared.txt', 'main\n')
        r, checkout, outputs = self.run_checkout('stave', [clash, self.entry])
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(outputs['batch-results'], 'conflict merged')
        self.assertIn(f'Candidate {clash} conflicts with main', r.stderr)
        self.assertIn('shared.txt: 1 hunks', r.stderr)
        self.assertEqual(git(checkout, 'rev-parse', f"{outputs['commit']}^2"), self.entry)
        self.assertEqual((checkout / 'shared.txt').read_text(), 'main\n')

    def test_a_batch_that_merges_nothing_names_no_commit_so_land_is_skipped(self):
        clash = self.entry_branch('m-2', 'shared.txt', 'clash\n')
        clash2 = self.entry_branch('m-3', 'shared.txt', 'clash too\n')
        self.advance_main('shared.txt', 'main\n')
        r, _, outputs = self.run_checkout('stave', [clash, clash2])
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(outputs['batch-results'], 'conflict conflict')
        self.assertNotIn('commit', outputs)
        self.assertIn('skipIfOutputMissing: true', steps(GATES['stave'])['land'])

    def test_a_lone_conflicting_entry_exits_with_ctrls_conflict_code(self):
        clash = self.entry_branch('m-2', 'shared.txt', 'clash\n')
        self.advance_main('shared.txt', 'main\n')
        for candidates in ([clash], []):
            with self.subTest(candidates=candidates):
                if not candidates:
                    self.entry = clash
                r, _, outputs = self.run_checkout('stave', candidates)
                self.assertEqual(r.returncode, 42, r.stdout + r.stderr)
                self.assertNotIn('commit', outputs)

    def test_an_unfetched_candidate_and_those_after_it_are_deferred(self):
        second = self.entry_branch('m-2', 'second.txt', 'second\n')
        missing = 'f' * 40
        r, _, outputs = self.run_checkout('stave', [self.entry, missing, second])
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(outputs['batch-results'], 'merged deferred deferred')

    def test_the_gate_declares_ctrls_batch_variables(self):
        checkout = steps(GATES['stave'])['checkout']
        self.assertIn('CTRL_LANDING_CANDIDATES: ""', checkout)
        self.assertIn('CTRL_LANDING_CONFLICT_EXIT: "42"', checkout)

    # The single-entry tests run on every gate already.
    test_an_entry_on_main_lands_as_itself = None
    test_a_base_moved_entry_is_replayed_onto_the_new_main = None
    test_a_conflict_fails_checkout_and_names_no_commit = None


class Gates(unittest.TestCase):
    def test_land_pushes_what_checkout_made(self):
        for gate, path in GATES.items():
            with self.subTest(gate=gate):
                s = steps(path)
                self.assertIn('commit: "$(steps.checkout.outputs.commit)"', s['land'])
                self.assertIn('checkout', needs(s['land']))

    def test_no_gate_refuses_a_base_moved_entry_before_checkout_replays_it(self):
        # The old fast-forward check failed exactly the entries ctrl now replays.
        # scripts/check-fast-forward.sh stays until this gate is on main:
        # main's gate before it still runs the script on the entry's tree.
        self.assertNotIn('fast-forward', steps(GATES['stave']))

    def test_land_web_runs_the_holiday_tests(self):
        verify = steps(GATES['web'])['verify']
        self.assertIn('_build/verify_site.py', verify)
        self.assertIn('cd holiday && node --test', verify)

    def test_land_web_finds_the_baked_chromium(self):
        # A run gets the step's env, not the image's ENV: without this the
        # perf budget looked in ~/.cache/ms-playwright (land-web-47cb9290).
        baked = re.search(r'^ENV PLAYWRIGHT_BROWSERS_PATH=(\S+)$',
                          (ROOT / 'ci/image/Dockerfile').read_text(), re.M).group(1)
        self.assertIn(f'env: {{PLAYWRIGHT_BROWSERS_PATH: {baked}}}',
                      steps(GATES['web'])['verify'])


class WorkBranches(unittest.TestCase):
    def test_every_branch_is_named_for_its_thread(self):
        task = re.sub(r'\s+', ' ', WORK.read_text())
        for output in ('branch', 'plugins_branch', 'web_branch'):
            self.assertTrue(f'{output}=work/<CTRL_WORK_THREAD id>' in task, output)
        agents = re.sub(r'\s+', ' ', (ROOT / 'AGENTS.md').read_text())
        self.assertIn('work/<CTRL_WORK_THREAD id>', agents)


if __name__ == '__main__':
    unittest.main()
