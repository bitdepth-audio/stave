import importlib.util
import json
import pathlib
import shutil
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('site_facts', ROOT / 'scripts' / 'site-facts.py')
site_facts = importlib.util.module_from_spec(spec)
spec.loader.exec_module(site_facts)

# The sources the claims read, copied from this checkout so the test
# follows the real wording.
STAVE_FILES = [
    'docs/quick-start.md', 'LICENSE', 'DSP.md', '.github/workflows/bloom-dist.yml',
    'tools/bitdepth-daw/LICENSE', 'tools/bitdepth-daw/Cargo.toml', 'tools/bitdepth-daw/README.md',
    'tools/bitdepth-daw/src/projects/recovery.rs', 'tools/bitdepth-daw/src/safe_mode.rs',
    'tools/bitdepth-daw/src/crash.rs', 'ci/stave-plugins/land.yaml', 'releases/v0.5.0.md', 'releases/v0.6.0.md', 'releases/bloom-0.0.1.md',
]


def commit(repo, message='c'):
    subprocess.run(['git', '-C', repo, 'add', '-A'], check=True)
    subprocess.run(['git', '-C', repo, '-c', 'user.name=t', '-c', 'user.email=t@t', 'commit', '-qm', message], check=True)
    return subprocess.check_output(['git', '-C', repo, 'rev-parse', 'HEAD'], text=True).strip()


class SiteFacts(unittest.TestCase):
    def setUp(self):
        self.tmp = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.stave = self.tmp / 'stave'
        for f in STAVE_FILES:
            (self.stave / f).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / f, self.stave / f)
        subprocess.run(['git', 'init', '-q', str(self.stave)], check=True)
        self.rev = commit(self.stave)
        subprocess.run(['git', '-C', str(self.stave), 'tag', 'v0.5.0'], check=True)
        self.plugins = self.tmp / 'stave-plugins'
        self.plugin('halo', 'use stave::dsp::circuit::topologies::bucket_brigade::BucketBrigade;\nuse stave::dsp::{Biquad, Stage};\n')
        self.plugin('vault', 'use stave::dsp::{DelayLine, Stage};\n')
        (self.plugins / 'LICENSE').write_text('MIT License\n\nCopyright (c) 2026 Bitdepth Audio\n')
        subprocess.run(['git', 'init', '-q', str(self.plugins)], check=True)
        commit(self.plugins)

    def plugin(self, slug, src):
        d = self.plugins / 'plugins' / slug
        (d / 'src').mkdir(parents=True)
        (d / 'tests').mkdir()
        (d / 'Cargo.toml').write_text(f'[package]\nname = "{slug}"\n')
        (d / 'src' / 'lib.rs').write_text(src)
        (d / 'tests' / 'checks.rs').write_text(f'stave_test::plugin_checks!(stave_{slug}_vst3::P);\n')
        (d / 'tests' / 'properties.rs').write_text('#[test]\nfn a() {}\n#[test]\nfn b() {}\n')

    def claims(self):
        return {c['id']: c for c in site_facts.claims(self.stave, self.plugins)}

    def test_each_claim_links_its_source_at_the_commit_that_says_it(self):
        c = self.claims()
        for key in ('recovery', 'safe-mode', 'crash-reports', 'bloom-gpl', 'stave-mit', 'plugins-mit', 'hosting'):
            self.assertEqual(c[key]['status'], 'shipped', key)
            self.assertTrue(c[key]['evidence'], key)
        self.assertEqual(c['recovery']['evidence'][0]['url'],
                         f'{site_facts.STAVE_REPO}/blob/{self.rev}/docs/quick-start.md#L'
                         + str(site_facts.find(self.stave, 'docs/quick-start.md', 'journalled continuously')))

    def test_a_sentence_the_docs_no_longer_say_fails_rather_than_publish(self):
        qs = self.stave / 'docs/quick-start.md'
        qs.write_text(qs.read_text().replace('unsaved work is journalled continuously', 'unsaved work is kept'))
        commit(self.stave)
        with self.assertRaises(site_facts.Unsupported):
            self.claims()

    def test_signing_and_compatibility_are_coming_until_their_data_exists(self):
        c = self.claims()
        self.assertEqual(c['macos-signed']['status'], 'coming')
        self.assertEqual(c['compatibility']['status'], 'coming')
        self.assertEqual(c['windows-unsigned']['status'], 'caveat')
        audit = self.stave / 'docs/ship/signing-audit.json'
        audit.parent.mkdir(parents=True)
        artifacts = [{'name': 'Bloom.dmg', 'os': 'macos', 'signed': True, 'notarized': True, 'stapled': True},
                     {'name': 'Anvil.pkg', 'os': 'macos', 'signed': True, 'notarized': True, 'stapled': False}]
        audit.write_text(json.dumps({'artifacts': artifacts}))
        commit(self.stave)
        self.assertEqual(self.claims()['macos-signed']['status'], 'coming')
        artifacts[1]['stapled'] = True
        audit.write_text(json.dumps({'artifacts': artifacts}))
        commit(self.stave)
        self.assertEqual(self.claims()['macos-signed']['status'], 'shipped')
        # compat/ as host pass (a) landed it: the store, with no cell recorded yet.
        shutil.copytree(ROOT / 'compat', self.stave / 'compat')
        commit(self.stave)
        self.assertEqual(self.claims()['compatibility']['status'], 'coming')
        matrix = self.stave / 'compat' / 'matrix.json'
        m = json.loads(matrix.read_text())
        m['cells'] = [{'plugin': 'kiln', 'host': 'reaper', 'os': 'linux', 'format': 'clap', 'result': 'pass'}]
        matrix.write_text(json.dumps(m))
        commit(self.stave)
        self.assertEqual(self.claims()['compatibility']['status'], 'shipped')

    def test_a_format_ships_when_the_quick_start_documents_it(self):
        formats = {f['id']: f['status'] for f in site_facts.formats(self.stave)}
        self.assertEqual(formats['stems'], 'shipped')
        self.assertEqual(formats['dawproject'], 'coming')
        qs = self.stave / 'docs/quick-start.md'
        qs.write_text(qs.read_text() + '- **DAWproject:** File › Open reads a .dawproject.\n')
        commit(self.stave)
        self.assertEqual({f['id']: f['status'] for f in site_facts.formats(self.stave)}['dawproject'], 'shipped')

    def test_a_plugin_shows_the_budgets_of_the_models_it_uses(self):
        v = site_facts.verification(self.stave, self.plugins)
        self.assertEqual([m['ledger'] for m in v['halo']['models']], ['H1'])
        self.assertEqual(v['vault']['models'], [])
        self.assertEqual(v['halo']['tests'], 2)
        self.assertIn('/plugins/halo/tests/checks.rs', v['halo']['conformance'])
        dsp = self.stave / 'DSP.md'
        dsp.write_text(dsp.read_text().replace('at 1.7e-11 dB', 'at 2e-11 dB'))
        commit(self.stave)
        with self.assertRaises(site_facts.Unsupported):
            site_facts.verification(self.stave, self.plugins)

    def test_the_plugins_gate_is_the_evidence_that_their_tests_run(self):
        self.assertIn('/ci/stave-plugins/land.yaml#L', site_facts.facts(self.stave, self.plugins)['plugin_gate']['url'])

    def test_the_changelog_puts_bloom_first_then_stave_newest_first(self):
        log = site_facts.changelog(self.stave)
        self.assertEqual([r['file'] for r in log], ['bloom-0.0.1.md', 'v0.6.0.md', 'v0.5.0.md'])
        self.assertEqual(log[0]['blocks'][1]['type'], 'date')
        self.assertIsNotNone(log[2]['date'])
        self.assertIsNone(log[1]['date'])

    def test_the_roadmap_is_the_series_threads_and_where_each_stands(self):
        def msg(ref, text, tags=(), refs=None, at='2026-12-20T00:00:00Z'):
            return {'ref': ref, 'at': at, 'message': {'text': text, 'tags': list(tags), 'references': refs}}
        board = [
            msg('a', 'Buyer trust 1/3: plugins pass in DAWs. Owner ask, 2026-12-18.\n\nMore.', ['work']),
            msg('b', 'Buyer trust 2/3: downloads are signed.', ['work']),
            msg('c', 'Buyer trust 3/3: the site has proof.', ['work']),
            msg('d', 'Revenue 1/6: something else.', ['work']),
            msg('e', 'Design.', ['design'], ['a']),
            msg('f', 'Approved.', ['approved'], ['a']),
            msg('g', 'Design.', ['design'], ['b']),
            msg('h', 'done: landed.', ['done'], ['c'], at='2026-12-22T09:00:00Z'),
            msg('i', 'Buyer trust 9/9: a reply quoting the series.', [], ['c']),
        ]
        path = self.tmp / 'board.json'
        path.write_text(json.dumps(board))
        r = site_facts.roadmap(path)
        self.assertEqual(r['snapshot'], '2026-12-22')
        self.assertEqual([(i['n'], i['state']) for i in r['items']], [(1, 'in progress'), (2, 'designed'), (3, 'done')])
        self.assertEqual(r['items'][0]['outcome'], 'plugins pass in DAWs.')


if __name__ == '__main__':
    unittest.main()
