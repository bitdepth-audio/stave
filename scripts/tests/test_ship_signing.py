"""The macOS ship scripts' portable parts, with fake macOS tools on PATH.

scripts/ship/keychain.sh turns the credentials lent to the ship step into
a run-local signing keychain without ever printing them;
scripts/ship/plugins-pkg.sh lays out one installer choice per format;
scripts/ship/uninstall-plugins.command removes only what the installer's
receipts name. What needs a real Mac (codesign, notarytool, Gatekeeper)
is ci/ship.yaml's to run (bitdepth-audio.work m-b1a0c102).
"""
from pathlib import Path
import base64
import json
import os
import re
import shutil
import subprocess
import tempfile
import textwrap
import unittest
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[2]
SHIP = ROOT / 'scripts' / 'ship'

APP_SHA = 'A' * 40
INSTALLER_SHA = 'B' * 40

FAKE_SECURITY = textwrap.dedent(f"""\
    #!/bin/bash
    echo "security $*" >> "$FAKE_LOG"
    case "$1" in
      import) cp "$2" "$FAKE_LOG.imported.$RANDOM" ;;
      find-identity)
        echo '  1) {APP_SHA} "Developer ID Application: <Example Developer> (TEAM000000)"'
        echo '  2) {INSTALLER_SHA} "Developer ID Installer: <Example Developer> (TEAM000000)"'
        echo '     2 valid identities found' ;;
      list-keychains) [[ "$*" == *" -s "* ]] || echo '    "/var/ci/Library/Keychains/login.keychain-db"' ;;
      create-keychain) touch "${{@: -1}}" ;;
    esac
""")

FAKE_XCRUN = textwrap.dedent("""\
    #!/bin/bash
    echo "xcrun $*" >> "$FAKE_LOG"
    if [[ $1 == notarytool && $2 == store-credentials ]]; then
      while (( $# )); do [[ $1 == --key ]] && cp "$2" "$FAKE_LOG.key"; shift; done
    fi
""")

FAKE_OPENSSL = '#!/bin/bash\necho 0123456789abcdef0123456789abcdef0123456789abcdef\n'


def fake_bin(tmp, tools):
    bin_dir = tmp / 'bin'
    bin_dir.mkdir()
    for name, body in tools.items():
        p = bin_dir / name
        p.write_text(body)
        p.chmod(0o755)
    return bin_dir


SECRETS = {
    'MACOS_CERTIFICATE_P12_BASE64': base64.b64encode(b'app-p12-bytes').decode(),
    'MACOS_CERTIFICATE_PASSWORD': 'app-p12-password-xyzzy',
    'MACOS_INSTALLER_P12_BASE64': base64.b64encode(b'installer-p12-bytes').decode(),
    'MACOS_INSTALLER_PASSWORD': 'installer-p12-password-plugh',
    'NOTARY_API_KEY_P8_BASE64': base64.b64encode(b'-----BEGIN PRIVATE KEY-----\nsecret\n').decode(),
    'NOTARY_API_KEY_ID': 'KEYID12345',
    'NOTARY_API_ISSUER': '69a6de70-0000-47e3-e053-5b8c7c11a4d1',
}


class Keychain(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.bin = fake_bin(self.tmp, {'security': FAKE_SECURITY, 'xcrun': FAKE_XCRUN, 'openssl': FAKE_OPENSSL})
        self.log = self.tmp / 'log'
        self.work = self.tmp / 'work'

    def keychain(self, action, secrets):
        env = {'PATH': f'{self.bin}:/usr/bin:/bin', 'HOME': str(self.tmp), 'FAKE_LOG': str(self.log), **secrets}
        return subprocess.run(['bash', str(SHIP / 'keychain.sh'), action, str(self.work)],
                              capture_output=True, text=True, env=env)

    def test_missing_credentials_are_named_and_nothing_is_made(self):
        partial = {k: v for k, v in SECRETS.items() if not k.startswith('NOTARY')}
        p = self.keychain('create', partial)
        self.assertEqual(p.returncode, 1)
        self.assertIn('NOTARY_API_KEY_P8_BASE64 NOTARY_API_KEY_ID NOTARY_API_ISSUER not set', p.stderr)
        self.assertFalse(self.log.exists(), 'no keychain is made without every credential')

    def test_create_exports_identities_and_never_prints_a_secret(self):
        p = self.keychain('create', SECRETS)
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual(p.stdout.strip(),
                         f'export STAVE_SIGN_IDENTITY={APP_SHA} STAVE_INSTALLER_IDENTITY={INSTALLER_SHA} '
                         f'STAVE_NOTARY_PROFILE=bitdepth-ship STAVE_SHIP_KEYCHAIN={self.work}/ship-signing.keychain-db')
        for k in ('MACOS_CERTIFICATE_P12_BASE64', 'MACOS_INSTALLER_P12_BASE64', 'NOTARY_API_KEY_P8_BASE64'):
            self.assertNotIn(SECRETS[k], p.stdout + p.stderr)
        self.assertNotIn('secret', p.stdout + p.stderr)
        # Both certificates were imported from their decoded bytes, and the
        # API key reached notarytool; none of the files is left behind.
        imported = sorted(f.read_bytes() for f in self.tmp.glob('log.imported.*'))
        self.assertEqual(imported, [b'app-p12-bytes', b'installer-p12-bytes'])
        self.assertEqual((self.tmp / 'log.key').read_bytes(), b'-----BEGIN PRIVATE KEY-----\nsecret\n')
        self.assertEqual(sorted(p.name for p in self.work.iterdir()), ['ship-signing.keychain-db'])
        calls = self.log.read_text()
        self.assertIn('-T /usr/bin/codesign -T /usr/bin/pkgbuild -T /usr/bin/productbuild', calls)
        self.assertIn('xcrun notarytool store-credentials bitdepth-ship', calls)
        self.assertIn(f'--key-id KEYID12345 --issuer {SECRETS["NOTARY_API_ISSUER"]} --keychain {self.work}/ship-signing.keychain-db', calls)

    def test_delete_removes_the_keychain(self):
        self.assertEqual(self.keychain('create', SECRETS).returncode, 0)
        p = self.keychain('delete', {})
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertIn(f'security delete-keychain {self.work}/ship-signing.keychain-db', self.log.read_text())


class CredentialsPage(unittest.TestCase):
    # ctrl lends the code-signing connection's named secrets plus its two
    # params (NOTARY_API_KEY_ID, NOTARY_API_ISSUER) as keychain.sh's
    # variables, all or none, so the page must fill every secret slot of
    # one connection (ctrl.work m-a02c0cdc).
    def test_every_secret_fills_one_slot_keychain_reads(self):
        page = json.loads((ROOT / 'ci' / 'ship' / 'credentials-page.json').read_text())
        secrets = [c for c in page['spec']['body'] if c['type'] == 'secret']
        loop = re.search(r'for v in (.*?); do', (SHIP / 'keychain.sh').read_text(), re.S).group(1)
        read = set(loop.replace('\\', ' ').split())
        params = {'NOTARY_API_KEY_ID', 'NOTARY_API_ISSUER'}
        self.assertEqual(read, set(SECRETS))
        self.assertEqual(sorted(c['credential']['name'] for c in secrets), sorted(read - params))
        self.assertEqual({c['credential']['connection'] for c in secrets},
                         {'ctrl:connection/bitdepth-audio-code-signing'})
        self.assertTrue(all(c['required'] and c['credential']['expiryWarningSecs'] > 0 for c in secrets))


class Installer(unittest.TestCase):
    def test_one_choice_per_format_and_only_the_named_plugins(self):
        with tempfile.TemporaryDirectory() as d:
            src = Path(d) / 'plugins'
            for rel in ('VST3/BitdepthTilt.vst3', 'VST3/BitdepthLucid.vst3', 'CLAP/BitdepthTilt.clap',
                        'Components/BitdepthTilt.component', 'Presets/BitdepthTilt/Bitdepth Audio/Tilt',
                        'Presets/BitdepthLucid/Bitdepth Audio/Lucid'):
                (src / rel).mkdir(parents=True)
            p = subprocess.run(['bash', str(SHIP / 'plugins-pkg.sh'), str(src), f'{d}/x.pkg', '--only', 'BitdepthTilt', '--dry-run'],
                               capture_output=True, text=True, cwd=ROOT)
        self.assertEqual(p.returncode, 0, p.stderr)
        out = p.stdout
        self.assertNotIn('BitdepthLucid', out)
        for folder, ident in (('VST3', 'vst3'), ('CLAP', 'clap'), ('Components', 'au')):
            self.assertIn(f'--install-location /Library/Audio/Plug-Ins/{folder} --identifier audio.bitdepth.plugins.{ident}', out)
        self.assertIn('--install-location /Library/Audio/Presets --identifier audio.bitdepth.plugins.presets', out)
        xml = out.split('+ write build/ship/pkg/distribution.xml:\n', 1)[1].split('\n+ ', 1)[0]
        doc = ET.fromstring('\n'.join(line[4:] for line in xml.splitlines()))
        self.assertEqual([c.get('id') for c in doc.findall('choice')], ['vst3', 'clap', 'au', 'presets', 'support'])
        self.assertIn('/Library/Audio/Presets', doc.find("choice[@id='presets']").get('description'))
        self.assertEqual(doc.find("choice[@id='support']").get('visible'), 'false')
        self.assertIn('Uninstall Bitdepth Plugins.command', out)


FAKE_PKGUTIL = textwrap.dedent("""\
    #!/bin/bash
    echo "pkgutil $*" >> "$FAKE_LOG"
    case "$1:$2" in
      --pkg-info:audio.bitdepth.plugins.vst3) echo "package-id: $2"; echo "location: Library/Audio/Plug-Ins/VST3" ;;
      --pkg-info:audio.bitdepth.plugins.support) echo "package-id: $2"; echo "location: /Library/Application Support/Bitdepth Plugins" ;;
      --pkg-info:audio.bitdepth.plugins.presets) echo "package-id: $2"; echo "location: Library/Audio/Presets" ;;
      --pkg-info:*) exit 1 ;;
      --files:audio.bitdepth.plugins.vst3)
        printf '%s\\n' BitdepthTilt.vst3 BitdepthTilt.vst3/Contents BitdepthTilt.vst3/Contents/Info.plist ;;
      --files:audio.bitdepth.plugins.support)
        printf '%s\\n' 'Uninstall Bitdepth Plugins.command' Uninstall.txt ;;
      --files:audio.bitdepth.plugins.presets)
        printf '%s\\n' 'Bitdepth Audio' 'Bitdepth Audio/Tilt' 'Bitdepth Audio/Tilt/Bright.vstpreset' \\
          'Bitdepth Audio/Tilt/Dark.vstpreset' 'Bitdepth Audio/Lucid' 'Bitdepth Audio/Lucid/Init.vstpreset' ;;
    esac
""")


class Uninstall(unittest.TestCase):
    def test_removes_only_what_the_receipts_name(self):
        with tempfile.TemporaryDirectory() as d:
            tmp = Path(d)
            root = tmp / 'root'
            vst3 = root / 'Library/Audio/Plug-Ins/VST3'
            (vst3 / 'BitdepthTilt.vst3/Contents').mkdir(parents=True)
            (vst3 / 'OtherVendor.vst3').mkdir()
            support = root / 'Library/Application Support/Bitdepth Plugins'
            support.mkdir(parents=True)
            (support / 'Uninstall.txt').write_text('x')
            (support / 'Uninstall Bitdepth Plugins.command').write_text('x')
            bin_dir = fake_bin(tmp, {'pkgutil': FAKE_PKGUTIL})
            log = tmp / 'log'
            p = subprocess.run(['bash', str(SHIP / 'uninstall-plugins.command')], capture_output=True, text=True,
                               env={'PATH': f'{bin_dir}:/usr/bin:/bin', 'FAKE_LOG': str(log), 'BITDEPTH_UNINSTALL_ROOT': str(root)})
            self.assertEqual(p.returncode, 0, p.stderr)
            self.assertFalse((vst3 / 'BitdepthTilt.vst3').exists())
            self.assertTrue((vst3 / 'OtherVendor.vst3').exists(), "another vendor's plugin stays")
            self.assertEqual(list(support.iterdir()), [])
            self.assertIn('removed 3 item(s)', p.stdout)
            calls = log.read_text()
            self.assertIn('pkgutil --forget audio.bitdepth.plugins.vst3', calls)
            self.assertIn('pkgutil --forget audio.bitdepth.plugins.support', calls)
            self.assertNotIn('--forget audio.bitdepth.plugins.clap', calls, 'a receipt that is not there is not forgotten')

    def test_factory_presets_go_and_a_saved_one_stays(self):
        with tempfile.TemporaryDirectory() as d:
            tmp = Path(d)
            root = tmp / 'root'
            vendor = root / 'Library/Audio/Presets/Bitdepth Audio'
            for rel in ('Tilt/Bright.vstpreset', 'Tilt/Dark.vstpreset', 'Tilt/Mine.vstpreset', 'Lucid/Init.vstpreset'):
                (vendor / rel).parent.mkdir(parents=True, exist_ok=True)
                (vendor / rel).write_text('x')
            bin_dir = fake_bin(tmp, {'pkgutil': FAKE_PKGUTIL})
            log = tmp / 'log'
            p = subprocess.run(['bash', str(SHIP / 'uninstall-plugins.command')], capture_output=True, text=True,
                               env={'PATH': f'{bin_dir}:/usr/bin:/bin', 'FAKE_LOG': str(log), 'BITDEPTH_UNINSTALL_ROOT': str(root)})
            self.assertEqual(p.returncode, 0, p.stderr)
            self.assertEqual(sorted(p.name for p in vendor.rglob('*')), ['Mine.vstpreset', 'Tilt'],
                             'the saved preset and its folder stay; the emptied Lucid folder goes')
            self.assertIn('removed 3 item(s)', p.stdout)
            self.assertIn('pkgutil --forget audio.bitdepth.plugins.presets', log.read_text())


if __name__ == '__main__':
    unittest.main()
