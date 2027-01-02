"""Both landing gates run on ctrl:image/stave-ci, and a landing rebuilds it.

ci/image/ bakes ci/tools.sh's pins into ctrl:image/stave-ci, so a gate on
it starts with its tools installed instead of fetching them into a cold
cache. ci/github-runner.yaml already runs on it; the gates moved once the
image had a stable version (m-425f5986), since a gate naming an image
without one is refused and would stop every landing. Each stave landing
then queues the image build at the commit it landed, so a pin change
reaches the gates on the next build.
"""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[2]
STAVE = ROOT / 'ci' / 'land.yaml'
PLUGINS = ROOT / 'ci' / 'stave-plugins' / 'land.yaml'
STAVE_CI = 'image: {image: "ctrl:image/stave-ci", channel: stable}'


def instances(path):
    return path.read_text().split('\ninstances:\n', 1)[1].split('\nsteps:\n', 1)[0]


class GateImage(unittest.TestCase):
    def test_stave_gate_runs_on_stave_ci(self):
        self.assertIn(STAVE_CI, instances(STAVE))
        self.assertNotIn('ctrl:image/session', instances(STAVE))

    def test_plugins_gate_runs_on_stave_ci(self):
        self.assertIn(STAVE_CI, instances(PLUGINS))
        self.assertNotIn('ctrl:image/session', instances(PLUGINS))

    def test_landing_queues_the_image_at_the_landed_commit(self):
        then = re.search(r'^then:\n((?:  .*\n)+)', STAVE.read_text(), re.M)
        self.assertIsNotNone(then, 'ci/land.yaml has no `then`')
        self.assertIn('- queue: "ctrl:queue/bitdepth-audio/image"\n'
                      '    rev: "$(steps.checkout.outputs.commit)"\n', then.group(1))


if __name__ == '__main__':
    unittest.main()
