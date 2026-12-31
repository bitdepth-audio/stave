"""The work worker declares every host its own steps download from.

A pipeline instance that declares no egress gets only its image's hosts
(the crates.io index and downloads for ctrl:image/session) and machines
that enforce egress refuse the rest: a work run's `ci/tools.sh install
alsa` was refused snapshot.ubuntu.com on 2026-12-31 (m-01a2c96e), which
fails the checks step before fmt. ci/work.yaml's worker now declares its
hosts; this keeps the list in step with ci/tools.sh's downloads and the
pipeline's own clones.
"""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[2]
WORK = ROOT / 'ci' / 'work.yaml'
TOOLS = ROOT / 'ci' / 'tools.sh'


def declared_hosts(text):
    """The worker's `egress: declared: hosts:` list."""
    # Splitting at `\nsteps:` takes the last host's newline with it.
    block = text.split('\ninstances:\n', 1)[1].split('\nsteps:\n', 1)[0] + '\n'
    m = re.search(r'^    egress:\n      declared:\n        hosts:\n((?:          - .+\n)+)',
                  block, re.M)
    if not m:
        return set()
    return {line.split('- ', 1)[1].strip() for line in m.group(1).splitlines()}


def url_hosts(text):
    return set(re.findall(r'https://([a-z0-9.-]+)', text))


class WorkEgress(unittest.TestCase):
    def setUp(self):
        self.work = WORK.read_text()
        self.hosts = declared_hosts(self.work)

    def test_tools_downloads_are_declared(self):
        missing = url_hosts(TOOLS.read_text()) - self.hosts
        self.assertFalse(missing, f'ci/tools.sh downloads from undeclared {sorted(missing)}')

    def test_clones_are_declared(self):
        steps = self.work.split('\nsteps:\n', 1)[1]
        missing = url_hosts(steps) - self.hosts
        self.assertFalse(missing, f'ci/work.yaml steps reach undeclared {sorted(missing)}')

    def test_github_release_redirects_are_declared(self):
        # GitHub release downloads (cargo-deny, cargo-machete, cmake, the
        # runner) answer with a redirect to its asset hosts.
        for host in ('objects.githubusercontent.com', 'release-assets.githubusercontent.com'):
            self.assertIn(host, self.hosts)


if __name__ == '__main__':
    unittest.main()
