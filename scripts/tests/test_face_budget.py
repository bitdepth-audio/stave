"""The stave gate's face frame budget is relative to main, measured serially.

tests/frame_budget.rs held the best of 20 Retina frames to an absolute
8 ms of CPU. On the gate that moved with the machine and with the cargo
steps running beside it: land-91fdca04 and land-77426de8 (2027-01-01,
unrelated commits) failed only there, at 10.72 ms best, for code that
measures ~4 ms alone (m-96fb69dd). ci/face-budget.sh now runs main and
the candidate in alternating rounds on the same instance, after every
other gate step, and ci/face_budget_verdict.py holds their ratio to a
budget, with main/main and an injected regression as controls.
"""
from pathlib import Path
import importlib.util
import re
import unittest

ROOT = Path(__file__).resolve().parents[2]
GATE = ROOT / 'ci' / 'land.yaml'
SCRIPT = ROOT / 'ci' / 'face-budget.sh'
HARNESS = ROOT / 'crates' / 'stave-face' / 'tests' / 'frame_budget.rs'

spec = importlib.util.spec_from_file_location('face_budget_verdict', ROOT / 'ci' / 'face_budget_verdict.py')
verdict = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verdict)


def runs(main, candidate, regressed, main_b=None):
    """Six rounds: the given best ms per side, the same every round."""
    lines = []
    for round in range(6):
        side = 'main-%d' % (round % 2)
        lines.append('%s %s 0' % (side, main_b if main_b and round % 2 else main))
        lines.append('candidate %s 0' % candidate)
        lines.append('injected-regression %s 0' % regressed)
    return verdict.parse(lines)


def failed(results):
    return [name for name, _, _, ok in results if not ok]


def steps():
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


def needs(body):
    m = re.search(r'^\s*needs: \[([^\]]*)\]', body, re.M)
    return [n.strip() for n in m.group(1).split(',')] if m else []


class Verdict(unittest.TestCase):
    def test_unchanged_code_on_a_loaded_machine_passes(self):
        # land-91fdca04's 10.72 ms, over the old 8 ms, on both sides.
        self.assertEqual(failed(verdict.checks(runs(10.70, 10.72, 20.1), 1.15)), [])

    def test_a_slower_candidate_fails(self):
        self.assertEqual(failed(verdict.checks(runs(4.0, 4.9, 9.0), 1.15)), ['candidate/main'])

    def test_a_candidate_within_the_budget_passes(self):
        self.assertEqual(failed(verdict.checks(runs(4.0, 4.5, 8.5), 1.15)), [])

    def test_noisy_main_fails(self):
        self.assertIn('main/main', failed(verdict.checks(runs(4.0, 4.0, 8.0, main_b=4.8), 1.15)))

    def test_an_invisible_regression_fails(self):
        self.assertEqual(failed(verdict.checks(runs(4.0, 4.0, 4.2), 1.15)),
                         ['injected-regression/candidate'])

    def test_one_slow_run_does_not_decide(self):
        lines = ['main-0 4.0 0', 'main-1 4.0 0'] * 3 + ['candidate 4.0 0'] * 5 + ['candidate 9.0 0']
        lines += ['injected-regression 8.0 0'] * 6
        self.assertEqual(failed(verdict.checks(verdict.parse(lines), 1.15)), [])


class Gate(unittest.TestCase):
    def test_face_budget_runs_after_every_other_cargo_step(self):
        all_steps = steps()
        others = set(all_steps) - {'checkout', 'tools', 'face-budget', 'land'}
        self.assertEqual(others - set(needs(all_steps['face-budget'])), set())

    def test_face_budget_runs_the_comparison_and_gates_the_landing(self):
        all_steps = steps()
        self.assertIn('ci/face-budget.sh', all_steps['face-budget'])
        self.assertIn('face-budget', needs(all_steps['land']))

    def test_main_and_the_candidate_build_in_separate_target_directories(self):
        # Cargo names both sides' artifacts alike; in one target directory
        # the candidate's build found main's binary fresh and the gate
        # compared main with itself (cd3fe6a2).
        text = SCRIPT.read_text()
        self.assertIn('--target-dir "$CARGO_TARGET_DIR/$2"', text)
        self.assertIn('build "$baseline_tree" main', text)
        self.assertIn('build "$repo" candidate', text)

    def test_the_harness_takes_the_script_switches(self):
        text = HARNESS.read_text()
        for switch in ('STAVE_FRAME_BUDGET_REPORT_ONLY', 'STAVE_FRAME_BUDGET_INJECT_REGRESSION'):
            self.assertIn(switch, text)
            self.assertIn(switch, SCRIPT.read_text())


if __name__ == '__main__':
    unittest.main()
