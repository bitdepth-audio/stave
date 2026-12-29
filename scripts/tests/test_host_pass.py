"""The host pass's runner (scripts/host-pass.py) writes cells compat/ accepts.

A host's job is a Lua table REAPER reads: a param name with a middle dot
once made it unreadable, and REAPER sat on the error dialog until the
timeout. Steps a host never finished fail with how it ended, the rest are
skipped; a failing cell is played twice and both attempts are kept.
"""
import importlib.util
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts'))
spec = importlib.util.spec_from_file_location('host_pass', ROOT / 'scripts' / 'host-pass.py')
host_pass = importlib.util.module_from_spec(spec)
spec.loader.exec_module(host_pass)
compat = host_pass.compat


def passed(*names, ms=5):
    return [{'step': n, 'result': 'pass', 'ms': ms, 'message': ''} for n in names]


class Lua(unittest.TestCase):
    def test_host_log_hides_the_run_local_ci_tools_directory(self):
        # Wherever CI_TOOLS is (a work run's mount, the pipeline's
        # target/ci-tools): the gate's machine-paths rule refuses some.
        raw = b'/src/stave/target/ci-tools/reaper/bin/reaper\n'
        self.assertEqual(host_pass.portable_log(raw, '/src/stave/target/ci-tools/'),
                         b'<ci-tools>/reaper/bin/reaper\n')
        self.assertEqual(host_pass.portable_log(raw, None), raw)

    def test_strings_are_utf8_with_only_lua_escapes(self):
        # Lua has no \\uXXXX escape: the name must be written as its bytes.
        self.assertEqual(host_pass.lua('Output · output'), '"Output · output"')
        self.assertEqual(host_pass.lua('a"b\\c\nd'), '"a\\034b\\092c\\010d"')

    def test_tables(self):
        self.assertEqual(host_pass.lua({'a': [1, 0.5], 'b': None, 'c': True}),
                         '{a = {1, 0.5}, b = nil, c = true}')

    def test_midi_velocity(self):
        self.assertEqual([host_pass.midi_velocity(v) for v in (102 / 127, 1.0, 0.0)], [102, 127, 1])


class Complete(unittest.TestCase):
    def test_every_step_passed(self):
        steps = passed(*compat.STEPS)
        self.assertEqual(host_pass.complete(steps, None), steps)
        self.assertEqual(compat.verdict(steps), 'pass')

    def test_the_step_the_host_died_in_fails_with_how_it_ended(self):
        out = host_pass.complete(passed('scan', 'instantiate'), 'REAPER exited with -11')
        self.assertEqual([s['result'] for s in out],
                         ['pass', 'pass', 'fail', 'skipped', 'skipped', 'skipped', 'skipped'])
        self.assertEqual(out[2]['message'], 'REAPER exited with -11')
        self.assertEqual(compat.verdict(out), 'fail')

    def test_steps_after_a_recorded_failure_are_skipped(self):
        steps = passed('scan') + [{'step': 'instantiate', 'result': 'fail', 'ms': 1, 'message': 'no'}]
        out = host_pass.complete(steps, None)
        self.assertEqual(out[1]['message'], 'no')
        self.assertTrue(all(s['result'] == 'skipped' for s in out[2:]))


class Cell(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.root = self.tmp / 'compat'
        self.root.mkdir()
        (self.root / 'README.md').write_text('')
        self.args = mock.Mock(bundles=str(self.tmp), compat=str(self.root), work=str(self.tmp / 'w'),
                              stave='stave', plugins_version='abc', run='ctrl:run/0123')
        self.host = mock.Mock(host='reaper')
        self.host.version.return_value = '7.86'

    def run_cell(self, attempts):
        it = iter(attempts)

        def attempt(host, stave, bundle, fmt, work, log):
            log.write('the host said this\n')
            steps, untested = next(it)
            files = {}
            if steps:
                work.mkdir(parents=True, exist_ok=True)
                (work / 'diff.json').write_text('{}')
                files['diff.json'] = work / 'diff.json'
            return steps, untested, files

        with mock.patch.object(host_pass, 'attempt', attempt):
            result = host_pass.run_cell(self.host, self.args, 'kiln', 'clap')
        self.assertEqual(compat.merge(self.root), [])
        self.assertEqual(compat.check(self.root), [])
        return result, json.loads((self.root / 'results/reaper/linux/clap/kiln.json').read_text())

    def test_a_pass_is_recorded_once_with_its_evidence(self):
        result, r = self.run_cell([(passed(*compat.STEPS), None)])
        self.assertEqual(result, 'pass')
        self.assertNotIn('attempts', r)
        self.assertEqual(r['evidence'], ['evidence/reaper/linux/clap/kiln/diff.json',
                                         'evidence/reaper/linux/clap/kiln/host.log'])
        self.assertEqual((r['run'], r['host_version'], r['plugin_version']), ('ctrl:run/0123', '7.86', 'abc'))

    def test_a_failure_is_played_again_and_both_are_kept(self):
        failing = host_pass.complete(passed('scan'), 'REAPER exited with 1')
        result, r = self.run_cell([(failing, None), (passed(*compat.STEPS), None)])
        self.assertEqual(result, 'pass')
        self.assertEqual([a['result'] for a in r['attempts']], ['fail'])

    def test_no_case_is_untested_with_the_reason(self):
        result, r = self.run_cell([(None, 'no case: could not open it')])
        self.assertEqual(result, 'untested')
        self.assertEqual(r['reason'], 'no case: could not open it')

    def test_the_summary_names_what_failed(self):
        failing = host_pass.complete(passed('scan'), 'REAPER exited with 1')
        self.run_cell([(failing, None), (failing, None)])
        results, _ = compat.load(self.root)
        self.assertEqual(compat.summary(results), [
            'reaper linux clap: 1 fail',
            '- kiln (reaper linux clap) fails instantiate: REAPER exited with 1'])


class Pipeline(unittest.TestCase):
    def test_the_pipeline_runs_scripts_that_exist(self):
        text = (ROOT / 'ci/host-pass.yaml').read_text()
        for script in ('scripts/host-pass/linux.sh', 'scripts/host-pass/commit.sh'):
            self.assertIn(script, text)
            self.assertTrue((ROOT / script).is_file(), script)
        commit = (ROOT / 'scripts/host-pass/commit.sh').read_text()
        self.assertIn('git add -A -f compat', commit)
        self.assertIn('reaper', text.split('tools.sh, install')[1].split(']')[0])


if __name__ == '__main__':
    unittest.main()
