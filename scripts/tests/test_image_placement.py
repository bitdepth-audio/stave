"""The image queue builds and verifies on any container machine, not pc alone."""
import json
from pathlib import Path
import subprocess
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]
IMAGE = ROOT / 'ci' / 'image.yaml'
PROMOTE = ROOT / 'ci' / 'image' / 'promote.sh'
PICK = ROOT / 'ci' / 'image' / 'verify_machine.py'


def machine(name, online='true', kinds=('container',), platform='linux/amd64', cpu='0.5'):
    facts = {
        'fact.ctrl/instance-kinds': list(kinds),
        'fact.ctrl/platform': platform,
        'fact.ctrl/cpu-utilization': cpu,
    }
    if online is not None:
        facts['fact.ctrl/online'] = online
    return {'meta': {'ref': f'ctrl:machine/{name}', 'facts': facts}}


def pick(machines):
    return subprocess.run([sys.executable, '-I', str(PICK)], input=json.dumps(machines),
                          capture_output=True, text=True)


class ImagePlacement(unittest.TestCase):
    def test_build_instance_is_not_pinned(self):
        instance = IMAGE.read_text().split('\ninstances:\n', 1)[1].split('\nsteps:\n', 1)[0]
        self.assertNotIn('placement:', instance)
        self.assertIn('source: {socket: buildkit}', instance)

    def test_promote_does_not_name_pc(self):
        self.assertNotIn('ctrl:machine/pc', PROMOTE.read_text())

    def test_picks_the_least_busy_online_container_machine(self):
        result = pick([
            machine('pc', online=None),
            machine('mini', kinds=(), platform='darwin/arm64'),
            machine('ctrl-node-2', cpu='0.9'),
            machine('box', cpu='0.2'),
            machine('ctrl-node-1', online='false', cpu='0.0'),
        ])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), 'ctrl:machine/box')

    def test_no_capable_machine_fails(self):
        result = pick([machine('pc', online=None), machine('laptop', kinds=())])
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, '')


if __name__ == '__main__':
    unittest.main()
