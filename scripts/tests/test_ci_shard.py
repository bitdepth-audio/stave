import importlib.util
import os
import pathlib
import re
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('ci_shard', ROOT / 'scripts' / 'ci-shard.py')
ci_shard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ci_shard)
GROUPS = [*ci_shard.GROUPS, ci_shard.REST]


class Shards(unittest.TestCase):
    def test_a_whole_workspace_is_split_without_overlap_or_gap(self):
        named = [f for g in ci_shard.GROUPS for f in ci_shard.share(g, ['--workspace'])[1::2]]
        self.assertEqual(sorted(named), ci_shard.NAMED)
        self.assertEqual(len(named), len(set(named)))
        rest = ci_shard.share('rest', ['--workspace'])
        self.assertEqual(rest[0], '--workspace')
        self.assertEqual(sorted(rest[2::2]), ci_shard.NAMED)

    def test_each_chosen_package_lands_in_exactly_one_shard(self):
        chosen = ['stave-core', 'stave-dsp', 'bitdepth-daw', 'stave-test', 'a-new-crate']
        selection = [f for p in chosen for f in ('-p', p)]
        landed = [p for g in GROUPS for p in ci_shard.share(g, selection)[1::2]]
        self.assertEqual(sorted(landed), sorted(chosen))
        self.assertIn('a-new-crate', ci_shard.share('rest', selection))

    def test_a_shard_with_nothing_chosen_has_no_work(self):
        self.assertEqual(ci_shard.share('dsp', ['-p', 'stave-core']), [])
        self.assertEqual(ci_shard.share('suites', []), [])

    def test_an_unknown_group_or_selection_is_refused(self):
        with self.assertRaises(SystemExit):
            ci_shard.share('nope', ['--workspace'])
        with self.assertRaises(SystemExit):
            ci_shard.share('dsp', ['--all'])

    def test_every_named_package_is_in_the_workspace(self):
        manifest = (ROOT / 'Cargo.toml').read_text()
        members = re.findall(r'"([^"]+)"', re.search(r'^members = \[(.*?)^\]', manifest, re.S | re.M)[1])
        names = {re.search(r'^\[package\]\nname = "([^"]+)"', (ROOT / m / 'Cargo.toml').read_text(), re.M)[1]
                 for m in members}
        self.assertGreater(len(names), len(ci_shard.NAMED))
        self.assertEqual(sorted(set(ci_shard.NAMED) - names), [])
        for group, packages in ci_shard.GROUPS.items():
            self.assertTrue(packages, group)


WORKFLOWS = ROOT / '.github' / 'workflows'


def shard_step(workflow):
    """The `run` block of `workflow`'s step that calls ci-shard.py, and the
    variable each of its inputs and outputs has there."""
    lines = (WORKFLOWS / workflow).read_text().splitlines()
    call = next(i for i, line in enumerate(lines) if 'ci-shard.py' in line and not line.lstrip().startswith('#'))
    start = max(i for i in range(call) if lines[i].strip() == 'run: |')
    indent = len(lines[start]) - len(lines[start].lstrip())
    block = []
    for line in lines[start + 1:]:
        if line.strip() and len(line) - len(line.lstrip()) <= indent:
            break
        block.append(line)
    script = '\n'.join(block)
    selection = re.search(r'ci-shard\.py \$\{\{ matrix\.group \}\} \$(\w+)', script)[1]
    outputs = re.findall(r'echo "(\w+)=\$', script)
    return script, selection, outputs


class Workflows(unittest.TestCase):
    """The shard step of each workflow that has one, run as the runner
    runs it (`bash -e`)."""

    def run_step(self, workflow, group, scope, selection, scripts=ROOT):
        script, variable, outputs = shard_step(workflow)
        with tempfile.TemporaryDirectory() as d:
            env_file = pathlib.Path(d) / 'env'
            env_file.touch()
            done = subprocess.run(
                ['bash', '-e', '-c', script.replace('${{ matrix.group }}', group)], cwd=scripts,
                env={'PATH': os.environ['PATH'], 'GITHUB_ENV': str(env_file),
                     'AFFECTED_SCOPE': scope, variable: selection},
                capture_output=True, text=True)
            written = dict(line.split('=', 1) for line in env_file.read_text().splitlines())
        self.assertEqual(sorted(written), sorted(outputs) if written else [])
        packages, _lib, no_tests = (written.get(o) for o in outputs) if written else (None, None, None)
        return done.returncode, packages, no_tests

    def workflows(self):
        found = sorted(p.name for p in WORKFLOWS.glob('*.yml') if 'ci-shard.py' in p.read_text())
        self.assertEqual(found, ['ci.yml', 'platforms.yml'])
        return found

    def test_a_failing_ci_shard_fails_the_step(self):
        for workflow in self.workflows():
            with self.subTest(workflow):
                code, packages, _ = self.run_step(workflow, 'suits', 'workspace', '--workspace')
                self.assertNotEqual(code, 0)
                self.assertIsNone(packages)
                code, packages, _ = self.run_step(workflow, 'dsp', 'packages', '--all')
                self.assertNotEqual(code, 0)
                self.assertIsNone(packages)

    def test_the_whole_workspace_leaves_no_shard_empty_or_untested(self):
        for workflow in self.workflows():
            for group in GROUPS:
                with self.subTest(workflow=workflow, group=group):
                    code, packages, no_tests = self.run_step(workflow, group, 'workspace', '--workspace')
                    self.assertEqual((code, no_tests), (0, 'fail'))
                    self.assertEqual(packages, ' '.join(ci_shard.share(group, ['--workspace'])))
                    self.assertTrue(packages)
            # A ci-shard.py that selects nothing of the whole workspace.
            with self.subTest(workflow), tempfile.TemporaryDirectory() as d:
                stub = pathlib.Path(d) / 'scripts' / 'ci-shard.py'
                stub.parent.mkdir()
                stub.write_text('#!/usr/bin/env python3\n')
                stub.chmod(0o755)
                code, packages, _ = self.run_step(workflow, 'dsp', 'workspace', '--workspace', scripts=d)
                self.assertNotEqual(code, 0)
                self.assertIsNone(packages)

    def test_a_change_may_leave_a_shard_without_work(self):
        for workflow in self.workflows():
            with self.subTest(workflow):
                self.assertEqual(self.run_step(workflow, 'dsp', 'packages', '-p stave-core'), (0, '', 'pass'))
                self.assertEqual(self.run_step(workflow, 'rest', 'packages', '-p stave-core'),
                                 (0, '-p stave-core', 'pass'))
                self.assertEqual(self.run_step(workflow, 'dsp', 'none', ''), (0, '', 'pass'))

    def test_no_workflow_sets_a_variable_from_a_command_inside_echo(self):
        # `echo "X=$(command)"` succeeds whatever `command` does.
        for path in sorted(WORKFLOWS.glob('*.yml')):
            for n, line in enumerate(path.read_text().splitlines(), 1):
                self.assertIsNone(re.search(r'echo "\w+=[^"]*\$\(', line), f'{path.name}:{n}: {line.strip()}')


if __name__ == '__main__':
    unittest.main()
