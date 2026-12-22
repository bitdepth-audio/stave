"""The tests that host Tilt have the time a cold build of it takes.

Tilt is built inside the test run, in a target directory of its own
(crates/bitdepth-editor/tests/support/tilt.rs). Warm, that takes seconds;
cold, on a gate busy with its other steps, past nextest's 2 min kill:
land-fe9754ff and land-bc1ac761 (2026-12-22, m-cca8a75d) failed only on
the two headless tests that build it. Every test binary that installs
Tilt runs under a `ci` override with longer to go.
"""
from pathlib import Path
import re
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
SECONDS = {'s': 1, 'm': 60}


def tilt_binaries():
    for test in sorted(ROOT.glob('*/*/tests/*.rs')):
        if re.search(r'\btilt::(install|install_in_scratch|library)\(', test.read_text()):
            manifest = tomllib.loads((test.parents[1] / 'Cargo.toml').read_text())
            yield f"{manifest['package']['name']}::{test.stem}"


def kill_after(timeout):
    period = re.fullmatch(r'(\d+)([sm])', timeout['period'])
    return int(period[1]) * SECONDS[period[2]] * timeout.get('terminate-after', 0)


class TiltTimeouts(unittest.TestCase):
    def test_every_binary_that_builds_tilt_has_six_minutes(self):
        config = tomllib.loads((ROOT / '.config' / 'nextest.toml').read_text())
        overrides = config['profile']['ci'].get('overrides', [])
        binaries = list(tilt_binaries())
        self.assertIn('bitdepth-daw::headless', binaries)
        for binary in binaries:
            given = [kill_after(o['slow-timeout']) for o in overrides
                     if 'slow-timeout' in o
                     and f'binary_id({binary})' in o['filter']]
            self.assertTrue(given, f'{binary} builds Tilt under the 2 min kill')
            self.assertGreaterEqual(given[0], 360, binary)


if __name__ == '__main__':
    unittest.main()
