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

The same holds for stave-plugins' scripts/prepare.sh, which both landing
gates run (stave's through ci/plugins.sh): its scripts/splinter-samples.sh
pip-installs numpy and soundfile from PyPI and fetches Splinter's sources
from raw.githubusercontent.com. A warm cache hid it until the gates were
unpinned; land-41e04edd then ran cold and exited 1 at `plugins` with a
403 on /simple/numpy/ (m-01a2d45b, 2027-01-02).

Cargo's registry is the image's to declare, as the session image does. The
gates moved to ctrl:image/stave-ci, which declared none, so a gate whose
machine had no warm /cache/cargo could not fetch a crate: the Rosin landing
land-stave-plugins-e855baae failed at `test` with `cargo metadata`'s 403 on
index.crates.io (m-01a2a13a, 2027-01-02). ci/image/image.yaml declares it.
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


def tools_hosts():
    hosts = set(re.findall(r'https://([a-z0-9.-]+)/', TOOLS.read_text()))
    for host in list(hosts):
        hosts |= REDIRECTS.get(host, set())
    return hosts
# scripts/prepare.sh's downloads in bitdepth-audio/stave-plugins (pip's index
# and its wheels, and samples.py's raw_url).
PREPARE_HOSTS = {'pypi.org', 'files.pythonhosted.org', 'raw.githubusercontent.com'}
# Cargo's sparse index and its crate downloads.
CRATES_HOSTS = {'index.crates.io', 'static.crates.io'}
IMAGE = ROOT / 'ci' / 'image' / 'image.yaml'


def image_egress():
    """The hosts ctrl:image/stave-ci's manifest declares as its own egress."""
    m = re.search(r'^  egress:\n((?:    - .*\n)+)', IMAGE.read_text(), re.M)
    return set(re.findall(r'- ([a-z0-9.-]+)', m.group(1))) if m else set()


def cargo_on_image():
    """The pipeline files with an instance on ctrl:image/stave-ci that runs cargo."""
    return [p for p in sorted((ROOT / 'ci').rglob('*.yaml'))
            if 'ctrl:image/stave-ci' in p.read_text() and p != IMAGE
            and re.search(r'\bcargo\b|ci/checks\.sh|ci/plugins\.sh', p.read_text())]


def preparers():
    """The pipeline files with a step that runs stave-plugins' scripts/prepare.sh
    (ci/plugins.sh and the host pass's scripts/host-pass/linux.sh run it)."""
    return [p for p in sorted((ROOT / 'ci').rglob('*.yaml'))
            if re.search(r'scripts/prepare\.sh|ci/plugins\.sh|scripts/host-pass/linux\.sh',
                         p.read_text())]


def installers():
    """The pipeline files with a step that runs `ci/tools.sh install` (ci/checks.sh does)."""
    return [p for p in sorted((ROOT / 'ci').rglob('*.yaml'))
            if re.search(r'tools\.sh,? install|ci/checks\.sh', p.read_text())]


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
        self.assertTrue({'ci/land.yaml', 'ci/stave-plugins/land.yaml', 'ci/host-pass.yaml'} <= names,
                        names)
        self.assertIn('scripts/prepare.sh', (ROOT / 'scripts/host-pass/linux.sh').read_text())

    def test_every_preparer_declares_prepare_hosts(self):
        for path in preparers():
            found = instances(path)
            self.assertTrue(found, path)
            for name, hosts in found.items():
                with self.subTest(pipeline=str(path.relative_to(ROOT)), instance=name):
                    self.assertIsNotNone(hosts, 'declares no egress hosts')
                    self.assertFalse(PREPARE_HOSTS - hosts, 'missing egress hosts')

    def test_cargo_on_image_found(self):
        names = {str(p.relative_to(ROOT)) for p in cargo_on_image()}
        self.assertTrue({'ci/land.yaml', 'ci/stave-plugins/land.yaml'} <= names, names)

    def test_image_declares_crates_hosts(self):
        self.assertTrue(cargo_on_image())
        self.assertFalse(CRATES_HOSTS - image_egress(), 'stave-ci declares no crates.io egress')


if __name__ == '__main__':
    unittest.main()
