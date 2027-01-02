import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
VERSION = re.search(r'^RUNNER_VERSION=(\S+)$', (ROOT / 'ci/tools.sh').read_text(), re.M).group(1)

# Like GitHub's Runner.Listener: it opens a log in _diag beside itself before anything else.
LISTENER = '#!/bin/bash\nset -e\nroot=$(dirname "$0")/..\nmkdir -p "$root/_diag"\n: > "$root/_diag/Runner.log"\necho ' + VERSION + '\n'

class ToolsRunner(unittest.TestCase):
    def test_version_runs_a_writable_copy_of_a_read_only_runner(self):
        # The image bakes the runner root-owned and read-only for the run user
        # (ctrl:pipeline/bitdepth-audio/image-70b665f7 aborted on _diag).
        with tempfile.TemporaryDirectory() as directory:
            baked = Path(directory) / 'baked'
            runner = baked / f'actions-runner-{VERSION}'
            (runner / 'bin').mkdir(parents=True)
            (runner / 'bin/Runner.Listener').write_text(LISTENER)
            (runner / '.installed').touch()
            tmp = Path(directory) / 'tmp'
            tmp.mkdir()
            for path in [runner / 'bin/Runner.Listener', runner / '.installed', runner / 'bin', runner]:
                path.chmod(0o555 if path.is_dir() or path.name == 'Runner.Listener' else 0o444)
            try:
                env = {k: v for k, v in os.environ.items() if k != 'ACTIONS_RUNNER_INPUT_JITCONFIG'}
                env.update(CI_TOOLS=str(Path(directory) / 'none'), CI_TOOLS_BAKED=str(baked), TMPDIR=str(tmp))
                result = subprocess.run(['bash', str(ROOT / 'ci/tools.sh'), 'runner', '--version'],
                                        env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout.strip(), VERSION)
                self.assertEqual(list(tmp.iterdir()), [], 'the copy is removed')
                self.assertFalse((runner / '_diag').exists())
            finally:
                for path in [runner, runner / 'bin']:
                    path.chmod(0o755)

    def test_image_checks_the_runner_through_tools_sh(self):
        dockerfile = (ROOT / 'ci/image/Dockerfile').read_text()
        self.assertIn('bash $t runner --version', dockerfile)
        self.assertNotIn('Runner.Listener', dockerfile)

if __name__ == '__main__':
    unittest.main()
