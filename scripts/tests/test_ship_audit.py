"""The signing audit's verdicts, from recorded codesign, spctl, stapler,
pkgutil and osslsigncode output (scripts/ship/audit.py).

Buyer trust 2/7 (bitdepth-audio.work m-b1a0c102): a page may claim only
what this audit shows, and the ship pipeline hands over no macOS file it
fails. The cases are what the ship scripts make today: Bloom's DMG
notarized but its app not stapled, the signed "unstable" DMG never
notarized, an ad-hoc dev build, and an unsigned Windows zip.
"""
from pathlib import Path
import importlib.util
import io
import os
import tempfile
import unittest
import zipfile
from contextlib import redirect_stdout, redirect_stderr

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('audit', ROOT / 'scripts' / 'ship' / 'audit.py')
audit = importlib.util.module_from_spec(spec)
spec.loader.exec_module(audit)

DEVID = 'Developer ID Application: <Example Developer> (TEAM000000)'

APP_NOTARIZED = f"""Executable=/Volumes/Bloom/Bloom.app/Contents/MacOS/Bloom
Identifier=audio.bitdepth.bloom
Format=app bundle with Mach-O thin (arm64)
CodeDirectory v=20500 size=51234 flags=0x10000(runtime) hashes=1590+7 location=embedded
Hash type=sha256 size=32
Signature size=9050
Authority={DEVID}
Authority=Developer ID Certification Authority
Authority=Apple Root CA
Timestamp=Dec 18, 2026 at 10:01:02
Notarization Ticket=stapled
Info.plist entries=19
TeamIdentifier=229RD42AYR
Runtime Version=15.0.0
Sealed Resources version=2 rules=13 files=412
Internal requirements count=1 size=212
"""

APP_NO_TICKET = APP_NOTARIZED.replace('Notarization Ticket=stapled\n', '')

ADHOC = """Executable=/tmp/build/Bloom.app/Contents/MacOS/Bloom
Identifier=audio.bitdepth.bloom
Format=app bundle with Mach-O thin (arm64)
CodeDirectory v=20400 size=51234 flags=0x2(adhoc) hashes=1590+7 location=embedded
Signature=adhoc
Info.plist entries=19
TeamIdentifier=not set
Sealed Resources version=2 rules=13 files=412
"""

PLUGIN_NO_RUNTIME = f"""Executable=/Library/Audio/Plug-Ins/VST3/BitdepthTilt.vst3/Contents/MacOS/BitdepthTilt
Identifier=audio.bitdepth.tilt.vst3
Format=bundle with Mach-O thin (arm64)
CodeDirectory v=20400 size=9000 flags=0x0(none) hashes=270+3 location=embedded
Authority={DEVID}
Authority=Developer ID Certification Authority
Authority=Apple Root CA
Signed Time=Dec 18, 2026 at 10:01:02
TeamIdentifier=229RD42AYR
"""

DMG_SIGNED = f"""Executable=/tmp/build/Bloom-0.9.0.dmg
Identifier=Bloom-0.9.0
Format=disk image
CodeDirectory v=20100 size=180 flags=0x0(none) hashes=1+2 location=embedded
Authority={DEVID}
Authority=Developer ID Certification Authority
Authority=Apple Root CA
Timestamp=Dec 18, 2026 at 10:03:40
TeamIdentifier=229RD42AYR
"""

UNSIGNED = 'Bloom.app: code object is not signed at all\n'

SPCTL_NOTARIZED = f"""Bloom.app: accepted
source=Notarized Developer ID
origin={DEVID}
"""
SPCTL_UNNOTARIZED = f"""Bloom-0.9.0-unstable.dmg: rejected
source=Unnotarized Developer ID
origin={DEVID}
"""
SPCTL_ADHOC = 'Bloom.app: rejected\n'

STAPLED = 'Processing: /Volumes/Bloom/Bloom.app\nThe validate action worked!\n'
NOT_STAPLED = 'Processing: /Volumes/Bloom/Bloom.app\nBloom.app does not have a ticket stapled to it.\n'

PKG_NOTARIZED = """Package "Bitdepth-Plugins-0.9.0.pkg":
   Status: signed by a developer certificate issued by Apple for distribution
   Notarization: trusted by the Apple notary service
   Signed with a trusted timestamp on: 2026-12-18 10:05:11 +0000
   Certificate Chain:
    1. Developer ID Installer: <Example Developer> (TEAM000000)
       Expires: 2031-12-18 00:00:00 +0000
    2. Developer ID Certification Authority
    3. Apple Root CA
"""


def row(kind, codesign, spctl, stapler, codesign_status=0, spctl_status=0, stapler_status=0):
    sig = audit.parse_codesign(codesign, codesign_status) if kind != 'pkg' else audit.parse_pkgutil(codesign, codesign_status)
    return audit.mac_row('x', kind, sig, audit.parse_spctl(spctl, spctl_status), audit.parse_stapler(stapler, stapler_status))


class Verdicts(unittest.TestCase):
    def test_notarized_stapled_app_passes(self):
        r = row('code', APP_NOTARIZED, SPCTL_NOTARIZED, STAPLED)
        self.assertTrue(r['pass'], r['problems'])
        self.assertEqual(r['signature'], DEVID + ', runtime')

    def test_app_inside_notarized_dmg_without_its_own_ticket_fails(self):
        # sign-and-notarize.sh staples only the DMG: a copy of the app
        # taken out of it passes only while the Mac is online.
        r = row('code', APP_NO_TICKET, SPCTL_NOTARIZED, NOT_STAPLED, stapler_status=65)
        self.assertFalse(r['pass'])
        self.assertEqual(r['problems'], ['no stapled ticket'])

    def test_signed_but_unnotarized_dmg_fails(self):
        # bloom-signed-app.sh --dmg: Developer ID, never sent to Apple.
        r = row('dmg', DMG_SIGNED, SPCTL_UNNOTARIZED, NOT_STAPLED, spctl_status=3, stapler_status=65)
        self.assertFalse(r['pass'])
        self.assertIn('spctl rejects it (Unnotarized Developer ID)', r['problems'])
        self.assertIn('no stapled ticket', r['problems'])
        self.assertNotIn('no hardened runtime', r['problems'], 'a disk image has no runtime to harden')

    def test_adhoc_dev_build_fails(self):
        r = row('code', ADHOC, SPCTL_ADHOC, NOT_STAPLED, spctl_status=3, stapler_status=65)
        self.assertFalse(r['pass'])
        self.assertEqual(r['signature'], 'ad-hoc')
        self.assertIn('ad-hoc signed', r['problems'])

    def test_unsigned_fails(self):
        r = row('code', UNSIGNED, SPCTL_ADHOC, NOT_STAPLED, codesign_status=1, spctl_status=3, stapler_status=65)
        self.assertEqual(r['signature'], 'unsigned')
        self.assertEqual(r['problems'][0], 'unsigned')

    def test_plugin_without_runtime_or_secure_timestamp_fails(self):
        r = row('code', PLUGIN_NO_RUNTIME, SPCTL_NOTARIZED, STAPLED)
        self.assertEqual(r['problems'], ['no hardened runtime', 'no secure timestamp'])

    def test_accepted_but_not_notarized_fails(self):
        # Accepted on the build Mac, whose own Developer ID is trusted.
        spctl = SPCTL_NOTARIZED.replace('Notarized Developer ID', 'Developer ID')
        r = row('code', APP_NOTARIZED, spctl, STAPLED)
        self.assertEqual(r['problems'], ['spctl accepts it as Developer ID, not notarized'])

    def test_notarized_pkg_passes(self):
        r = row('pkg', PKG_NOTARIZED, SPCTL_NOTARIZED.replace('Bloom.app', 'Bitdepth-Plugins-0.9.0.pkg'), STAPLED)
        self.assertTrue(r['pass'], r['problems'])
        self.assertEqual(r['signature'], 'Developer ID Installer: <Example Developer> (TEAM000000)')

    def test_unsigned_pkg_fails(self):
        r = row('pkg', 'Package "x.pkg":\n   Status: no signature\n', 'x.pkg: rejected\nsource=no usable signature\n', NOT_STAPLED,
                codesign_status=1, spctl_status=3, stapler_status=65)
        self.assertEqual(r['problems'][0], 'unsigned')


class Authenticode(unittest.TestCase):
    def test_unsigned(self):
        self.assertEqual(audit.parse_osslsigncode('No signature found.\n\nFailed\n', 1), 'unsigned')

    def test_signed(self):
        out = 'Signer\'s certificate:\n\tSubject: /CN=Bitdepth Audio\n\nSignature verification: ok\n\nSucceeded\n'
        self.assertEqual(audit.parse_osslsigncode(out, 0), 'signed (/CN=Bitdepth Audio)')

    def test_broken_signature(self):
        self.assertEqual(audit.parse_osslsigncode('Signature verification: failed\n\nFailed\n', 1), 'signature invalid')


class Report(unittest.TestCase):
    def test_table_and_exit_status(self):
        rows = [row('code', APP_NOTARIZED, SPCTL_NOTARIZED, STAPLED),
                row('dmg', DMG_SIGNED, SPCTL_UNNOTARIZED, NOT_STAPLED, spctl_status=3, stapler_status=65),
                audit.other_row('Bloom-0.9.0-windows-x86_64.zip → Bloom.exe', 'Windows', 'unsigned')]
        md = audit.table(rows)
        self.assertEqual(md.count('\n'), 5)
        self.assertIn('| pass |', md)
        self.assertIn('**fail**: spctl rejects it (Unnotarized Developer ID); no stapled ticket', md)
        self.assertIn('| Windows | unsigned | n/a | n/a | - |', md)
        self.assertEqual(len(audit.failed(rows)), 1, 'only macOS items decide the exit status')

    def test_mac_files_are_not_passed_without_a_mac(self):
        if audit.sys.platform == 'darwin':
            self.skipTest('checks for real on a Mac')
        with tempfile.TemporaryDirectory() as d:
            dmg = os.path.join(d, 'Bloom-0.9.0.dmg')
            open(dmg, 'w').close()
            with redirect_stdout(io.StringIO()) as out, redirect_stderr(io.StringIO()):
                self.assertEqual(audit.main([dmg]), 1)
            self.assertIn('not checked: needs a Mac', out.getvalue())

    def test_windows_zip_lists_every_program_and_plugin(self):
        with tempfile.TemporaryDirectory() as d:
            z = os.path.join(d, 'Bloom-0.9.0-windows-x86_64.zip')
            with zipfile.ZipFile(z, 'w') as f:
                f.writestr('Bloom-0.9.0/Bloom.exe', b'MZ')
                f.writestr('Bloom-0.9.0/LICENSE.txt', b'GPL')
                f.writestr('Bloom-0.9.0/Plugins/CLAP/BitdepthTilt.clap', b'MZ')
                f.writestr('Bloom-0.9.0/Plugins/VST3/BitdepthTilt.vst3/Contents/x86_64-win/BitdepthTilt.vst3', b'MZ')
            rows = audit.collect(z)
        self.assertEqual([r['artifact'].split(' → ')[1] for r in rows],
                         ['Bloom-0.9.0/Bloom.exe', 'Bloom-0.9.0/Plugins/CLAP/BitdepthTilt.clap',
                          'Bloom-0.9.0/Plugins/VST3/BitdepthTilt.vst3/Contents/x86_64-win/BitdepthTilt.vst3'])
        self.assertTrue(all(r['platform'] == 'Windows' and r['pass'] is None for r in rows))


class Evidence(unittest.TestCase):
    """--json is docs/ship/signing-audit.json, which the site's /trust/ page
    reads through scripts/site-facts.py (m-ddf3533d)."""

    def signing(self, rows):
        spec = importlib.util.spec_from_file_location('site_facts', ROOT / 'scripts' / 'site-facts.py')
        site_facts = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(site_facts)
        with tempfile.TemporaryDirectory() as d:
            (Path(d) / 'docs' / 'ship').mkdir(parents=True)
            workflow = Path(d) / '.github' / 'workflows'
            workflow.mkdir(parents=True)
            (workflow / 'bloom-dist.yml').write_text('STAVE_WIN_SIGN_CERT\n')
            (Path(d) / 'docs' / 'ship' / 'signing-audit.json').write_text(audit.json.dumps(audit.evidence(rows)))
            site_facts.pin = lambda *a, **k: 'pinned'
            return site_facts.signing(d)[0]

    def test_json_is_what_site_facts_reads(self):
        app = row('code', APP_NOTARIZED, SPCTL_NOTARIZED, STAPLED)
        dmg = row('dmg', DMG_SIGNED, SPCTL_UNNOTARIZED, NOT_STAPLED, spctl_status=3, stapler_status=65)
        win = audit.other_row('Bloom.zip → Bloom.exe', 'Windows', 'unsigned')
        self.assertEqual(audit.evidence([app])['artifacts'][0],
                         {'name': 'x', 'os': 'macos', 'signed': True, 'notarized': True, 'stapled': True,
                          'pass': True, 'problems': []})
        self.assertEqual(self.signing([app, dmg, win])['status'], 'coming', 'an unnotarized DMG keeps the claim back')
        self.assertEqual(self.signing([app, win])['status'], 'shipped')

    def test_unchecked_mac_file_is_not_evidence(self):
        r = audit.other_row('Bloom.dmg', 'macOS', 'not checked', ['not checked: needs a Mac'])
        r['pass'] = False
        self.assertEqual(audit.evidence([r])['artifacts'][0]['signed'], False)


if __name__ == '__main__':
    unittest.main()
