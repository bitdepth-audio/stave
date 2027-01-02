"""Every pipeline that installs ci/tools.sh's tools may reach their hosts.

ctrl now admits a new instance that says nothing about egress as
`declared` with no hosts: the image's (crates.io, npm, Playwright) and the
machine's repository host (github.com) go through, anything else is
refused. ci/tools.sh downloads ALSA from snapshot.ubuntu.com, rustup and
both toolchains from static.rust-lang.org, and GitHub release assets,
which github.com redirects to release-assets.githubusercontent.com. So
work-e472fa94's `checks` (m-b1a0c106) exited 22 at `ci/tools.sh install
alsa` with curl's 403, and the agent's own attempts raised the
egress-refused alert m-01a2c96f (2026-12-31). Each instance of a pipeline
that runs `ci/tools.sh install` now declares those hosts.

stave-plugins' scripts/prepare.sh (its Splinter one-shots) makes a venv
with pip from pypi.org, whose wheels come from files.pythonhosted.org, and
fetches the sample origins from raw.githubusercontent.com. The venv lives
in the instance's cache, so a warm gate reached none of them; unpinned
(83cbacd6), land-9a7dedba's `plugins` ran cold and exited 1 at the pip
install, raising egress-refused m-01a2d52c (2027-01-02). Each instance of
a pipeline that runs prepare.sh, itself or through ci/plugins.sh, declares
those hosts too.
"""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[2]
TOOLS = ROOT / 'ci' / 'tools.sh'
# Hosts a download from a host in ci/tools.sh is redirected to.
REDIRECTS = {
    'github.com': {'release-assets.githubusercontent.com', 'objects.githubusercontent.com'},
}
# scripts/prepare.sh's hosts in stave-plugins (scripts/splinter-samples.sh
# and plugins/splinter/tools/samples.py), another repository, so listed.
PREPARE_HOSTS = {'pypi.org', 'files.pythonhosted.org', 'raw.githubusercontent.com'}


def tools_hosts():
    hosts = set(re.findall(r'https://([a-z0-9.-]+)/', TOOLS.read_text()))
    for host in list(hosts):
        hosts |= REDIRECTS.get(host, set())
    return hosts


def installers():
    """The pipeline files with a step that runs `ci/tools.sh install`."""
    return [p for p in sorted((ROOT / 'ci').rglob('*.yaml'))
            if re.search(r'tools\.sh,? install', p.read_text())]


def preparers():
    """The pipeline files with a step that runs stave-plugins' scripts/prepare.sh."""
    return [p for p in sorted((ROOT / 'ci').rglob('*.yaml'))
            if re.search(r'ci/plugins\.sh|scripts/prepare\.sh', p.read_text())]


def instances(path):
    """Each instance of a pipeline file and the egress hosts it declares."""
    text = path.read_text().split('\ninstances:\n', 1)[1]
    text = re.split(r'\n\S', text, maxsplit=1)[0]
    out, name, in_hosts = {}, None, False
    for line in text.splitlines():
        m = re.match(r'^  ([a-z][a-z0-9-]*):\s*$', line)
        if m:
            name, in_hosts = m.group(1), False
            out[name] = None
        elif name and re.match(r'^\s+hosts:\s*$', line):
            in_hosts = True
            out[name] = set()
        elif in_hosts and (m := re.match(r'^\s+- ([a-z0-9.-]+)\s*$', line)):
            out[name].add(m.group(1))
        else:
            in_hosts = False
    return out


class Egress(unittest.TestCase):
    def test_tools_hosts(self):
        self.assertTrue({'snapshot.ubuntu.com', 'static.rust-lang.org', 'github.com',
                         'release-assets.githubusercontent.com'} <= tools_hosts())

    def test_installers_found(self):
        names = {str(p.relative_to(ROOT)) for p in installers()}
        self.assertTrue({'ci/land.yaml', 'ci/work.yaml', 'ci/stave-plugins/land.yaml'} <= names, names)

    def test_every_installer_declares_tools_hosts(self):
        need = tools_hosts()
        for path in installers():
            found = instances(path)
            self.assertTrue(found, path)
            for name, hosts in found.items():
                with self.subTest(pipeline=str(path.relative_to(ROOT)), instance=name):
                    self.assertIsNotNone(hosts, 'declares no egress hosts')
                    self.assertFalse(need - hosts, 'missing egress hosts')

    def test_preparers_found(self):
        names = {str(p.relative_to(ROOT)) for p in preparers()}
        self.assertTrue({'ci/land.yaml', 'ci/stave-plugins/land.yaml'} <= names, names)

    def test_every_preparer_declares_prepare_hosts(self):
        for path in preparers():
            for name, hosts in instances(path).items():
                with self.subTest(pipeline=str(path.relative_to(ROOT)), instance=name):
                    self.assertIsNotNone(hosts, 'declares no egress hosts')
                    self.assertFalse(PREPARE_HOSTS - hosts, 'missing egress hosts')


if __name__ == '__main__':
    unittest.main()
