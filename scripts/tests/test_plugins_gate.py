"""ci/stave-plugins/land.yaml runs stave's pinned tools, which stave-plugins does not have."""
from pathlib import Path
import re
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
GATE = ROOT / 'ci' / 'stave-plugins' / 'land.yaml'
NEXTEST = ROOT / 'ci' / 'stave-plugins' / 'nextest.toml'


def steps():
    """Each step's name and its lines (the gate's `steps:` map, two-space keys)."""
    text = GATE.read_text().split('\nsteps:\n', 1)[1]
    out, name = {}, None
    for line in text.splitlines():
        m = re.match(r'^  ([a-z][a-z0-9-]*):\s*$', line)
        if m:
            name = m.group(1)
            out[name] = []
        elif name:
            out[name].append(line)
    return {k: '\n'.join(v) for k, v in out.items()}


def needs(body):
    m = re.search(r'^\s*needs: \[([^\]]*)\]', body, re.M)
    return [n.strip() for n in m.group(1).split(',')] if m else []


class PluginsGate(unittest.TestCase):
    def test_tools_come_from_a_stave_clone(self):
        # stave-plugins has no ci/: a step that runs `ci/tools.sh` from its
        # checkout exits 127 (land-stave-plugins-b4c456e8 and every one before).
        all_steps = steps()
        for name, body in all_steps.items():
            self.assertNotRegex(body, r'[\[,]\s*ci/tools\.sh',
                                f'{name} runs ci/tools.sh relative to stave-plugins')
        self.assertIn('git clone', all_steps['tools'])
        self.assertIn('https://github.com/bitdepth-audio/stave.git /cache/stave', all_steps['tools'])

    def test_steps_that_use_the_clone_wait_for_it(self):
        all_steps = steps()

        def after_tools(name, seen=()):
            return any(n == 'tools' or (n not in seen and after_tools(n, seen + (n,)))
                       for n in needs(all_steps[name]))

        users = [n for n, b in all_steps.items() if '/cache/stave/' in b and n != 'tools']
        self.assertTrue(users)
        for name in users:
            self.assertTrue(after_tools(name), f'{name} uses /cache/stave before tools cloned it')

    def test_land_needs_every_check(self):
        all_steps = steps()
        required = set(needs(all_steps['land']))
        # Everything is a check but checkout, tools and prepare, which the
        # checks themselves need, and test, which clippy needs.
        for name in all_steps:
            if name in ('checkout', 'tools', 'prepare', 'test', 'land'):
                continue
            self.assertIn(name, required, f'land does not wait for {name}')

    def test_a_loaded_gate_reports_slow_tests_and_kills_only_hung_ones(self):
        # stave-plugins' `ci` profile kills a test at 10 s, for GitHub's
        # runners. On the shared gate machine tests ran 4x slower than alone:
        # a 2.5 s test was killed (land-stave-plugins-ea1f5805).
        test = steps()['test']
        self.assertIn('--tool-config-file, "ctrl-gate:/cache/stave/ci/stave-plugins/nextest.toml"', test)
        self.assertIn('--profile, ctrl-gate', test)
        self.assertNotIn('--profile, ci', test)
        profile = tomllib.loads(NEXTEST.read_text())['profile']['ctrl-gate']
        self.assertFalse(profile['fail-fast'])
        period = int(profile['slow-timeout']['period'].removesuffix('s'))
        self.assertEqual(period, 10, 'a test past 10 s is still reported')
        self.assertGreaterEqual(period * profile['slow-timeout']['terminate-after'], 60)


if __name__ == '__main__':
    unittest.main()
