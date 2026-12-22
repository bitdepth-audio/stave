"""The stave gate builds Tilt before Bloom's headless tests ask for it.

tools/bitdepth-daw/tests/headless.rs installs Tilt through
crates/bitdepth-editor/tests/support/tilt.rs, which builds it with cargo in
a target directory of its own (CARGO_TARGET_TMPDIR/tilt). Nothing in the
gate built that directory, so each landing built Tilt and its dependencies
cold inside the two plugin tests: 89-93 s when they passed, a TIMEOUT at
nextest's 120 s when they did not (land-85979d98, land-bf60c617 and
land-eae47f05). A gate step now builds it there first, and linux-test
waits for it.
"""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[2]
GATE = ROOT / 'ci' / 'land.yaml'
TILT = ROOT / 'crates' / 'bitdepth-editor' / 'tests' / 'support' / 'tilt.rs'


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


def argv(body):
    m = re.search(r'argv: \[([^\]]*)\]', body)
    return [a.strip().strip('"') for a in m.group(1).split(',')] if m else []


def target_dir(body):
    m = re.search(r'CARGO_TARGET_DIR: ([^,}\s]+)', body)
    return m.group(1) if m else None


def depends(all_steps, step, on):
    seen, todo = set(), [step]
    while todo:
        for n in needs(all_steps[todo.pop()]):
            if n == on:
                return True
            if n not in seen:
                seen.add(n)
                todo.append(n)
    return False


class TiltBeforeTheTests(unittest.TestCase):
    def test_the_tests_build_tilt_in_their_tmpdir(self):
        # What the gate step reproduces: if this changes, change it too.
        src = TILT.read_text()
        self.assertIn('join("tilt")', src)
        self.assertIn('CARGO_TARGET_TMPDIR', src)
        for arg in ('"build"', '"--lib"', '"-p"', '"stave-tilt-vst3"'):
            self.assertIn(arg, src)
        self.assertNotIn('"--features"', src)
        self.assertNotIn('"--release"', src)

    def test_linux_test_waits_for_tilt_built_where_its_tests_look(self):
        all_steps = steps()
        # Cargo sets CARGO_TARGET_TMPDIR to the test's target directory's tmp/.
        tilt = target_dir(all_steps['linux-test']) + '/tmp/tilt'
        builders = []
        for name, body in all_steps.items():
            a = argv(body)
            if 'stave-tilt-vst3' in a and 'build' in a and '--target-dir' in a:
                if a[a.index('--target-dir') + 1] == tilt:
                    builders.append((name, a))
        self.assertEqual(len(builders), 1, f'no step builds Tilt in {tilt}')
        name, a = builders[0]
        self.assertIn('--lib', a)
        self.assertNotIn('--release', a)
        self.assertNotIn('--features', a)
        self.assertEqual(a[:3], ['bash', 'ci/tools.sh', 'run'],
                         'the pinned cargo, as the tests\' env!("CARGO")')
        self.assertTrue(depends(all_steps, 'linux-test', name),
                        f'linux-test does not wait for {name}')


if __name__ == '__main__':
    unittest.main()
