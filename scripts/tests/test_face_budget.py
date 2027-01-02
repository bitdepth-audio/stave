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
import os
import re
import shutil
import subprocess
import tempfile
import textwrap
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


# A cargo that builds nothing: `--no-run` names a fake test binary per
# target directory, and the absolute-budget run passes unless
# FAKE_ABSOLUTE_FAILS. The binary prints the harness's summary line,
# FAKE_MAIN_MS/FAKE_CANDIDATE_MS best ms, doubled by the injected regression
# unless FAKE_INVISIBLE_REGRESSION.
FAKE_CARGO = textwrap.dedent(r'''
    #!/usr/bin/env bash
    set -eu
    args=" $* "
    target=$(sed -n 's/.* --target-dir \([^ ]*\) .*/\1/p' <<<"$args")
    echo "cargo$args" >> "$FAKE_LOG"
    if [[ $args != *" --no-run "* ]]; then
      [[ -z ${FAKE_ABSOLUTE_FAILS:-} ]] || { echo 'test result: FAILED'; exit 101; }
      [[ -z ${STAVE_FRAME_BUDGET_REPORT_ONLY:-} ]] || { echo 'absolute run was report-only'; exit 1; }
      echo 'test result: ok'; exit 0
    fi
    side=candidate; [[ $target == */main ]] && side=main
    mkdir -p "$target"
    printf '#!/usr/bin/env bash\nside=%s\n' "$side" > "$target/frame_budget"
    cat >> "$target/frame_budget" <<'EOF'
    ms=$FAKE_CANDIDATE_MS; [[ $side == main ]] && ms=$FAKE_MAIN_MS
    if [[ -n ${STAVE_FRAME_BUDGET_INJECT_REGRESSION:-} && -z ${FAKE_INVISIBLE_REGRESSION:-} ]]; then
      ms=$(python3 -c "print($ms * 2)")
    fi
    echo "2x Retina live spectrum: best $ms ms, median $ms ms CPU"
    echo 'test result: ok'
    EOF
    chmod +x "$target/frame_budget"
    if [[ $args == *" --message-format=json "* ]]; then
      printf '{"reason":"compiler-artifact","executable":"%s","target":{"name":"frame_budget"}}\n' "$target/frame_budget"
    fi
    ''').lstrip()


def gate_run(**env):
    """ci/face-budget.sh in a scratch repo with the fake cargo: its exit code,
    its output and the cargo calls it made."""
    tmp = Path(tempfile.mkdtemp())
    try:
        repo, bin_dir = tmp / 'repo', tmp / 'bin'
        for rel in ('ci/face-budget.sh', 'ci/face_budget_verdict.py',
                    'crates/stave-face/tests/frame_budget.rs'):
            (repo / rel).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / rel, repo / rel)
        git = ['git', '-C', str(repo), '-c', 'user.name=t', '-c', 'user.email=t@t']
        subprocess.run(git[:3] + ['init', '-q'], check=True)
        subprocess.run(git + ['add', '.'], check=True)
        subprocess.run(git + ['commit', '-qm', 'main'], check=True)
        subprocess.run(git + ['update-ref', 'refs/remotes/origin/main', 'HEAD'], check=True)
        bin_dir.mkdir()
        (bin_dir / 'cargo').write_text(FAKE_CARGO)
        (bin_dir / 'cargo').chmod(0o755)
        log = tmp / 'cargo.log'
        full_env = dict(os.environ, PATH=f'{bin_dir}:{os.environ["PATH"]}', FAKE_LOG=str(log),
                        CARGO_TARGET_DIR=str(tmp / 'target'), TMPDIR=str(tmp),
                        FAKE_MAIN_MS='4.0', FAKE_CANDIDATE_MS='4.0', FACE_BUDGET_ROUNDS='2')
        full_env.pop('FACE_BUDGET_ENFORCE', None)
        full_env.update(env)
        done = subprocess.run(['bash', 'ci/face-budget.sh'], cwd=repo, env=full_env,
                              capture_output=True, text=True)
        calls = log.read_text().splitlines() if log.exists() else []
        return done.returncode, done.stdout + done.stderr, calls
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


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


class Observe(unittest.TestCase):
    """Stage 1: the gate's steps come from main's ci/land.yaml, so the
    comparison can only be seen on stave-gate-1 once it is on main. Until
    its controls have passed there (FACE_BUDGET_ENFORCE=1 then), the 8 ms
    check still decides and the comparison only reports."""

    def test_the_absolute_budget_still_decides(self):
        code, out, calls = gate_run(FAKE_ABSOLUTE_FAILS='1')
        self.assertNotEqual(code, 0, out)
        self.assertNotIn('--no-run', ' '.join(calls))

    def test_a_failed_comparison_only_reports(self):
        code, out, calls = gate_run(FAKE_CANDIDATE_MS='5.0')
        self.assertEqual(code, 0, out)
        self.assertRegex(out, r'FRAME_BUDGET candidate/main: 5\.00 / 4\.00 ms = 1\.250 .*FAILED')
        self.assertIn('FRAME_BUDGET observe-only', out)
        self.assertTrue(any('--no-run' not in c for c in calls))

    def test_every_run_and_ratio_is_printed(self):
        code, out, _ = gate_run()
        self.assertEqual(code, 0, out)
        for name in ('main/main', 'candidate/main', 'injected-regression/candidate'):
            self.assertRegex(out, rf'FRAME_BUDGET {name}: .* ok')
        self.assertIn('FRAME_BUDGET candidate runs (best, median ms CPU): [(4.0, 4.0), (4.0, 4.0)]', out)


class Enforce(unittest.TestCase):
    def test_a_slower_candidate_fails(self):
        code, out, calls = gate_run(FACE_BUDGET_ENFORCE='1', FAKE_CANDIDATE_MS='5.0')
        self.assertNotEqual(code, 0, out)
        self.assertIn("candidate's frame costs more", out)
        # The ratio replaces the absolute run.
        self.assertTrue(all('--no-run' in c for c in calls), calls)

    def test_an_invisible_regression_fails(self):
        code, out, _ = gate_run(FACE_BUDGET_ENFORCE='1', FAKE_INVISIBLE_REGRESSION='1')
        self.assertNotEqual(code, 0, out)
        self.assertIn('cannot see a regression', out)

    def test_unchanged_code_passes(self):
        code, out, _ = gate_run(FACE_BUDGET_ENFORCE='1')
        self.assertEqual(code, 0, out)


class Gate(unittest.TestCase):
    def test_face_budget_runs_after_every_other_cargo_step(self):
        all_steps = steps()
        others = set(all_steps) - {'checkout', 'tools', 'face-budget', 'land'}
        self.assertEqual(others - set(needs(all_steps['face-budget'])), set())

    def test_face_budget_runs_the_comparison_and_gates_the_landing(self):
        all_steps = steps()
        self.assertIn('ci/face-budget.sh', all_steps['face-budget'])
        self.assertIn('face-budget', needs(all_steps['land']))

    def test_the_ratio_decides_on_the_gate(self):
        # Stage 2: land-ba5577bd's face-budget, the first on stave-gate-1,
        # resolved main/main (1.022) and saw the injected regression (1.954).
        self.assertIn('FACE_BUDGET_ENFORCE: "1"', steps()['face-budget'])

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
