"""The compatibility store holds only what a host-pass run recorded.

compat/ (FRAMEWORK.md F-DAW, bitdepth-audio.work m-b1a0c101) is data the
pipeline writes: scripts/check-compat.sh refuses a result that names no
run, a verdict its steps do not support, missing or oversized evidence,
and a matrix.json that is not exactly what results/ merges to.
"""
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('compat', ROOT / 'scripts' / 'compat.py')
compat = importlib.util.module_from_spec(spec)
spec.loader.exec_module(compat)


def steps(failing=None):
    out = []
    for name in compat.STEPS:
        if failing and compat.STEPS.index(name) > compat.STEPS.index(failing):
            result = 'skipped'
        else:
            result = 'fail' if name == failing else 'pass'
        out.append({'step': name, 'result': result, 'ms': 10, 'message': ''})
    return out


def result(**over):
    r = {
        'schema': 1, 'plugin': 'kiln', 'plugin_version': 'abc123',
        'host': 'reaper', 'host_version': '7.29', 'os': 'linux',
        'os_version': 'Ubuntu 24.04', 'format': 'clap', 'result': 'pass',
        'steps': steps(), 'run': 'ctrl:run/bitdepth-audio/host-pass-1',
        'date': '2026-12-22', 'evidence': [],
    }
    r.update(over)
    return r


class Store(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp()) / 'compat'
        self.root.mkdir()
        self.addCleanup(shutil.rmtree, self.root.parent, ignore_errors=True)

    def put(self, r, path=None):
        path = path or f'results/{r["host"]}/{r["os"]}/{r["format"]}/{r["plugin"]}.json'
        f = self.root / path
        f.parent.mkdir(parents=True, exist_ok=True)
        f.write_text(json.dumps(r))

    def evidence(self, name, size, r=None):
        r = r or result()
        rel = f'{compat.evidence_dir(r)}{name}'
        f = self.root / rel
        f.parent.mkdir(parents=True, exist_ok=True)
        f.write_bytes(b'x' * size)
        return rel

    def problems_after_merge(self):
        self.assertEqual(compat.merge(self.root), [])
        return compat.check(self.root)

    def assertRefused(self, says):
        problems = compat.merge(self.root) or compat.check(self.root)
        self.assertTrue(any(says in p for p in problems), problems)

    def test_the_committed_store_passes(self):
        out = subprocess.run([str(ROOT / 'scripts' / 'check-compat.sh')],
                             capture_output=True, text=True)
        self.assertEqual(out.returncode, 0, out.stderr)

    def test_merged_results_check_and_name_their_first_failing_step(self):
        log = self.evidence('host.log', 100, result(plugin='bloom-verb'))
        self.put(result())
        self.put(result(plugin='bloom-verb', result='fail', steps=steps('state'), evidence=[log]))
        self.put(result(plugin='tilt', os='windows', result='untested', steps=[],
                        reason='no Windows machine on the fleet', os_version=''))
        self.assertEqual(self.problems_after_merge(), [])
        m = json.loads((self.root / 'matrix.json').read_text())
        self.assertEqual([c['plugin'] for c in m['cells']], ['bloom-verb', 'kiln', 'tilt'])
        self.assertEqual(m['cells'][0]['failed_step'], 'state')
        self.assertEqual(m['cells'][2]['reason'], 'no Windows machine on the fleet')
        self.assertEqual(m['steps'], list(compat.STEPS))

    def test_a_hand_edited_matrix_is_refused(self):
        self.put(result())
        self.assertEqual(self.problems_after_merge(), [])
        m = self.root / 'matrix.json'
        m.write_text(m.read_text().replace('"pass"', '"fail"'))
        problems = compat.check(self.root)
        self.assertTrue(any('never edited' in p for p in problems), problems)

    def test_a_result_must_name_the_run_that_recorded_it(self):
        for run in ('', 'by hand', 'ctrl:pipeline/x'):
            self.put(result(run=run))
            self.assertRefused('never written by hand')

    def test_the_verdict_follows_from_the_steps(self):
        self.put(result(result='pass', steps=steps('bounce')))
        self.assertRefused('its steps say fail')
        self.put(result(steps=steps()[:-1]))
        self.assertRefused('not every step ran')
        self.put(result(steps=list(reversed(steps()))))
        self.assertRefused('not in the pass order')
        self.put(result(result='untested', steps=[]))
        self.assertRefused('untested without a reason')
        self.put(result(result='fail', steps=steps('scan')))
        self.assertRefused('a failure without evidence')

    def test_a_result_sits_where_its_fields_say(self):
        self.put(result(), 'results/reaper/macos/clap/kiln.json')
        self.assertRefused('its fields put it at results/reaper/linux/clap/kiln.json')
        shutil.rmtree(self.root / 'results')
        self.put(result(format='au'))
        self.assertRefused('macOS only')
        shutil.rmtree(self.root / 'results')
        self.put(result(host='garageband'))
        self.assertRefused("host 'garageband'")

    def test_evidence_is_present_under_its_cell_and_under_the_cap(self):
        self.put(result(evidence=['evidence/reaper/linux/clap/kiln/host.log']))
        self.assertRefused('is missing')
        big = self.evidence('host.log', compat.EVIDENCE_CAP + 1)
        self.put(result(evidence=[big]))
        self.assertRefused('over the')
        self.put(result(evidence=['evidence/bloom/linux/clap/kiln/host.log']))
        self.assertRefused('is not under evidence/reaper/linux/clap/kiln/')

    def test_unnamed_evidence_and_stray_files_are_refused(self):
        self.put(result())
        self.evidence('orphan.log', 10)
        self.assertRefused('evidence no result names')
        shutil.rmtree(self.root / 'evidence')
        (self.root / 'notes.txt').write_text('hand-written')
        self.assertRefused('not part of the store')


class Gate(unittest.TestCase):
    def test_the_gate_and_the_tree_rules_run_the_check(self):
        self.assertIn('scripts/check-compat.sh', (ROOT / 'ci' / 'land.yaml').read_text())
        self.assertIn('scripts/check-compat.sh', (ROOT / 'scripts' / 'gates.sh').read_text())


if __name__ == '__main__':
    unittest.main()
