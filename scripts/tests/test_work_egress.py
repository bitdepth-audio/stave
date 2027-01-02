"""The work worker declares every host its own steps reach.

test_egress.py holds every pipeline that runs `ci/tools.sh install` to
ci/tools.sh's download hosts. The worker's steps also clone stave-plugins
and bitdepth.audio over plain https, and a worker that leaves one of those
hosts undeclared is refused it (m-01a2c96e). Agents in the worker also
read GitHub's API (rulesets, runs; api.github.com was refused on
2026-12-31, m-01a2c87b), fetch archives and check the live site and shop. And they build
stave-plugins and run the host pass (scripts/host-pass/linux.sh), both of
which need stave-plugins' scripts/prepare.sh: Splinter's build.rs refuses a
checkout without its samples. A Bloom thread's matrix run was refused
pypi.org on 2027-01-02 (m-01a2d69c).
This keeps the worker's list in step with all three.
"""
from pathlib import Path
import re
import unittest

from test_egress import PREPARE_HOSTS, instances

ROOT = Path(__file__).resolve().parents[2]
WORK = ROOT / 'ci' / 'work.yaml'


def url_hosts(text):
    return set(re.findall(r'https://([a-z0-9.-]+)', text))


# Hosts the agent itself reaches while it works a thread.
AGENT_HOSTS = {'api.github.com', 'codeload.github.com', 'bitdepth.audio',
               'shop.bitdepth.audio', 'ab.chatgpt.com'}


class WorkEgress(unittest.TestCase):
    def test_agent_hosts_are_declared(self):
        missing = AGENT_HOSTS - (instances(WORK)['worker'] or set())
        self.assertFalse(missing, f'the worker does not declare {sorted(missing)}')

    def test_prepare_hosts_are_declared(self):
        missing = PREPARE_HOSTS - (instances(WORK)['worker'] or set())
        self.assertFalse(missing, f'the worker does not declare {sorted(missing)}')

    def test_clones_are_declared(self):
        steps = WORK.read_text().split('\nsteps:\n', 1)[1]
        missing = url_hosts(steps) - (instances(WORK)['worker'] or set())
        self.assertFalse(missing, f'ci/work.yaml steps reach undeclared {sorted(missing)}')


if __name__ == '__main__':
    unittest.main()
