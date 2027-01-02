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

crates.io, npm and Playwright were the image's: ctrl:image/session
declares them, and an instance on it may reach them. ctrl:image/stave-ci
is built from the session image but is its own image resource, and
ci/image/image.yaml declared no egress, so the gates lost crates.io when
they moved onto it (m-425f5986). A warm Cargo registry at /cache hid it
until land-0f410db3's stave-gate-1 asked index.crates.io and was refused
(m-01a2d70a, 2027-01-02). The stave-ci image now declares the session
image's hosts.

REAPER's download moved behind a redirect: www.reaper.fm/files/… now
answers 302 to dlcf.reaper.fm, which no instance declared, so `ci/tools.sh
install reaper` exited 22 with curl's 403 (m-9b3f88dd, 2027-01-02), and the
host pass's `tools` step with it.
"""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[2]
TOOLS = ROOT / 'ci' / 'tools.sh'
# Hosts a download from a host in ci/tools.sh is redirected to.
REDIRECTS = {
    'github.com': {'release-assets.githubusercontent.com', 'objects.githubusercontent.com'},
    'www.reaper.fm': {'dlcf.reaper.fm'},
}


def tools_hosts():
    hosts = set(re.findall(r'https://([a-z0-9.-]+)/', TOOLS.read_text()))
    for host in list(hosts):
        hosts |= REDIRECTS.get(host, set())
    return hosts
# ctrl:image/session's egress (`ctrl get ctrl:image/session`), which
# ctrl:image/stave-ci must declare too: Cargo's sparse index and its crates,
# npm's registry and Playwright's browser downloads.
IMAGE_HOSTS = {'index.crates.io', 'static.crates.io', 'registry.npmjs.org', 'cdn.playwright.dev',
               'playwright.download.prss.microsoft.com', 'play.googleapis.com'}


def image_hosts():
    """The egress hosts ci/image/image.yaml declares for ctrl:image/stave-ci."""
    text = (ROOT / 'ci' / 'image' / 'image.yaml').read_text()
    m = re.search(r'\n  egress:\n((?:    - [a-z0-9.-]+\s*(?:#.*)?\n)+)', text)
    return set(re.findall(r'- ([a-z0-9.-]+)', m.group(1))) if m else set()


# scripts/prepare.sh's downloads in bitdepth-audio/stave-plugins (pip's index
# and its wheels, and samples.py's raw_url).
PREPARE_HOSTS = {'pypi.org', 'files.pythonhosted.org', 'raw.githubusercontent.com'}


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

    def test_stave_ci_image_declares_session_hosts(self):
        self.assertFalse(IMAGE_HOSTS - image_hosts(), 'ci/image/image.yaml: missing egress hosts')


if __name__ == '__main__':
    unittest.main()
