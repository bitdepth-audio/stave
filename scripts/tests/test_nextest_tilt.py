"""Bloom's headless tests find Tilt built before their time starts.

crates/bitdepth-editor/tests/support/tilt.rs builds Tilt with cargo on
first use. Cold, that took 90 s of the 120 s nextest gives a test, and
under the gate's load both headless tests timed out (land-85979d98,
land-bf60c617, land-b6f776d3, land-bc1ac761). nextest's setup script
`build-tilt` builds it first; the candidate's own .config/nextest.toml
carries it, so it does not wait on the gate's land.yaml.
"""
from pathlib import Path
import re
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
NEXTEST = ROOT / '.config' / 'nextest.toml'
SCRIPT = ROOT / 'scripts' / 'build-tilt.sh'
TILT = ROOT / 'crates' / 'bitdepth-editor' / 'tests' / 'support' / 'tilt.rs'
HEADLESS = 'binary_id(bitdepth-daw::headless)'


def config():
    return tomllib.loads(NEXTEST.read_text())


class BuildTilt(unittest.TestCase):
    def test_the_gate_profile_builds_tilt_before_the_headless_tests(self):
        # ci/land.yaml's linux-test runs `--profile ci`.
        self.assertIn('--profile, ci,', (ROOT / 'ci' / 'land.yaml').read_text())
        c = config()
        self.assertIn('setup-scripts', c.get('experimental', []))
        self.assertIn('build-tilt', c['scripts']['setup'])
        for profile in ('ci', 'default'):
            bound = [s for s in c['profile'][profile].get('scripts', [])
                     if s.get('setup') == 'build-tilt']
            self.assertEqual([s['filter'] for s in bound], [HEADLESS], profile)

    def test_the_test_timeout_is_unchanged(self):
        for profile in ('ci', 'default'):
            self.assertEqual(config()['profile'][profile]['slow-timeout'],
                             {'period': '30s', 'terminate-after': 4}, profile)

    def test_the_script_builds_what_the_test_builds_where_the_test_looks(self):
        script = SCRIPT.read_text()
        test = TILT.read_text()
        # The same cargo arguments, so the test's build is a no-op.
        build = re.search(r'\.args\(\[(.*?)\]\)', test, re.S).group(1)
        for arg in re.findall(r'"([^"]+)"', build):
            if arg != 'build':
                self.assertIn(f' {arg}', script, arg)
        # The directory: CARGO_TARGET_TMPDIR/tilt, named to the test.
        self.assertIn('dir="$target/tmp/tilt"', script)
        self.assertIn('STAVE_TILT_TARGET_DIR=$dir', script)
        self.assertIn('"$NEXTEST_ENV"', script)
        self.assertIn('env::var_os("STAVE_TILT_TARGET_DIR")', test)
        self.assertIn('env!("CARGO_TARGET_TMPDIR")).join("tilt")', test)


if __name__ == '__main__':
    unittest.main()
