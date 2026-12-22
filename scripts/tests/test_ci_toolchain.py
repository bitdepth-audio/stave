import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class Toolchain(unittest.TestCase):
    def test_fleet_verifies_and_hosted_installs(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)
            tool = path / 'rustup'
            tool.write_text('#!/bin/sh\nprintf "%s\\n" "$*" > "$TRACE"\nexit "${RESULT:-0}"\n')
            tool.chmod(0o755)
            trace = path / 'trace'
            env = dict(os.environ, PATH=directory+':'+os.environ['PATH'], TRACE=str(trace))
            for mode, expected in [('self-hosted', 'run 1.86.0 rustc --version'), ('github-hosted', 'toolchain install 1.86.0 --profile minimal')]:
                env['RUNNER_ENVIRONMENT'] = mode
                subprocess.run([str(ROOT/'scripts/ci-toolchain.sh'),'1.86.0'], env=env, check=True)
                self.assertEqual(trace.read_text().strip(), expected)
            env['RUNNER_ENVIRONMENT'] = 'github-hosted'
            subprocess.run([str(ROOT/'scripts/ci-toolchain.sh')], env=env, cwd=ROOT, check=True)
            self.assertEqual(trace.read_text().strip(), 'toolchain install')
            env.update(RUNNER_ENVIRONMENT='self-hosted', RESULT='1')
            failed = subprocess.run([str(ROOT/'scripts/ci-toolchain.sh'),'1.86.0'], env=env)
            self.assertNotEqual(failed.returncode, 0)

    def test_baked_tools_are_used_and_never_installed(self):
        # ctrl:image/stave-ci bakes main's pins into CI_TOOLS_BAKED: a gate
        # finds a version there and leaves CI_TOOLS alone; a version that
        # is not baked (a pin the commit changed) is CI_TOOLS'.
        script = (ROOT/'ci/tools.sh').read_text()
        pinned = next(l.split('"')[1] for l in (ROOT/'rust-toolchain.toml').read_text().splitlines()
                      if l.startswith('channel'))
        rustup = next(l.split('=')[1] for l in script.splitlines() if l.startswith('RUSTUP_VERSION='))
        name = f'rust-{pinned}-rustup-{rustup}'
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)
            for tools in ('baked', 'cache'):
                (path/tools/name/'bin').mkdir(parents=True)
                cargo = path/tools/name/'bin'/'cargo'
                cargo.write_text(f'#!/bin/sh\necho {tools}\n')
                cargo.chmod(0o755)
            env = dict(os.environ, CI_TOOLS=str(path/'cache'), CI_TOOLS_BAKED=str(path/'baked'))
            run = lambda: subprocess.run(['bash', str(ROOT/'ci/tools.sh'), 'run', 'cargo'], env=env,
                                         check=True, capture_output=True, text=True).stdout.strip()
            (path/'cache'/name/'.installed').touch()
            self.assertEqual(run(), 'cache')
            (path/'baked'/name/'.installed').touch()
            self.assertEqual(run(), 'baked')
            env.pop('CI_TOOLS_BAKED')
            self.assertEqual(run(), 'cache')

    def test_runner_starts_a_writable_copy_once_lent(self):
        # ci/github-runner.yaml: the step is lent ACTIONS_RUNNER_INPUT_JITCONFIG
        # and runs a copy of the baked runner, which stays untouched.
        script = (ROOT/'ci/tools.sh').read_text()
        version = next(l.split('=')[1] for l in script.splitlines() if l.startswith('RUNNER_VERSION='))
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)
            baked = path/'baked'/f'actions-runner-{version}'
            baked.mkdir(parents=True)
            run_sh = baked/'run.sh'
            run_sh.write_text('#!/bin/sh\ncd "$(dirname "$0")" && touch written && echo "$ACTIONS_RUNNER_INPUT_JITCONFIG $PWD"\n')
            run_sh.chmod(0o755)
            (path/'tmp').mkdir()
            env = dict(os.environ, CI_TOOLS=str(path/'cache'), CI_TOOLS_BAKED=str(path/'baked'), TMPDIR=str(path/'tmp'))
            env.pop('ACTIONS_RUNNER_INPUT_JITCONFIG', None)
            runner = lambda: subprocess.run(['bash', str(ROOT/'ci/tools.sh'), 'runner'], env=env,
                                            capture_output=True, text=True)
            self.assertEqual(runner().returncode, 2)  # not installed
            (baked/'.installed').touch()
            unlent = runner()
            self.assertEqual(unlent.returncode, 2)
            self.assertIn('lend: [github-runner]', unlent.stderr)
            env['ACTIONS_RUNNER_INPUT_JITCONFIG'] = 'jit'
            lent = runner()
            self.assertEqual(lent.returncode, 0, lent.stderr)
            config, where = lent.stdout.split()
            self.assertEqual(config, 'jit')
            self.assertTrue(where.startswith(str(path/'tmp')))
            self.assertFalse((baked/'written').exists())
            self.assertFalse((path/'cache').exists())
