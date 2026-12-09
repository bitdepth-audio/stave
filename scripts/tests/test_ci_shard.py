import importlib.util
import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('ci_shard', ROOT / 'scripts' / 'ci-shard.py')
ci_shard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ci_shard)
GROUPS = [*ci_shard.GROUPS, ci_shard.REST]


class Shards(unittest.TestCase):
    def test_a_whole_workspace_is_split_without_overlap_or_gap(self):
        named = [f for g in ci_shard.GROUPS for f in ci_shard.share(g, ['--workspace'])[1::2]]
        self.assertEqual(sorted(named), ci_shard.NAMED)
        self.assertEqual(len(named), len(set(named)))
        rest = ci_shard.share('rest', ['--workspace'])
        self.assertEqual(rest[0], '--workspace')
        self.assertEqual(sorted(rest[2::2]), ci_shard.NAMED)

    def test_each_chosen_package_lands_in_exactly_one_shard(self):
        chosen = ['stave-core', 'stave-dsp', 'bitdepth-daw', 'stave-test', 'a-new-crate']
        selection = [f for p in chosen for f in ('-p', p)]
        landed = [p for g in GROUPS for p in ci_shard.share(g, selection)[1::2]]
        self.assertEqual(sorted(landed), sorted(chosen))
        self.assertIn('a-new-crate', ci_shard.share('rest', selection))

    def test_a_shard_with_nothing_chosen_has_no_work(self):
        self.assertEqual(ci_shard.share('dsp', ['-p', 'stave-core']), [])
        self.assertEqual(ci_shard.share('suites', []), [])

    def test_an_unknown_group_or_selection_is_refused(self):
        with self.assertRaises(SystemExit):
            ci_shard.share('nope', ['--workspace'])
        with self.assertRaises(SystemExit):
            ci_shard.share('dsp', ['--all'])

    def test_every_named_package_is_in_the_workspace(self):
        manifest = (ROOT / 'Cargo.toml').read_text()
        members = re.findall(r'"([^"]+)"', re.search(r'^members = \[(.*?)^\]', manifest, re.S | re.M)[1])
        names = {re.search(r'^\[package\]\nname = "([^"]+)"', (ROOT / m / 'Cargo.toml').read_text(), re.M)[1]
                 for m in members}
        self.assertGreater(len(names), len(ci_shard.NAMED))
        self.assertEqual(sorted(set(ci_shard.NAMED) - names), [])
        for group, packages in ci_shard.GROUPS.items():
            self.assertTrue(packages, group)


if __name__ == '__main__':
    unittest.main()
