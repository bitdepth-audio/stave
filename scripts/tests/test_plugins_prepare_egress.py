"""ci/plugins.sh lints without Splinter when the gate may not reach PyPI.

stave-plugins' scripts/prepare.sh pip-installs numpy and soundfile, and the
land queue builds a gate from main's ci/land.yaml, so until that declares
PyPI every landing failed at `plugins` with a 403 (land-41e04edd,
land-5962bc3f, land-9a7dedba; m-01a2d45b, 2027-01-02). A gate that reaches
PyPI still has to prepare. Driven end to end with fake curl, cargo and
`git clone` on PATH.
"""
from pathlib import Path
import os
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]

FAKE_GIT = '''#!/bin/sh
if [ "$1" = clone ]; then
  for last; do :; done
  mkdir -p "$last/scripts"
  printf '#!/bin/sh\\necho prepared >> "$LOG"\\n' > "$last/scripts/prepare.sh"
  printf '#!/bin/sh\\n' > "$last/scripts/link-framework.sh"
  chmod +x "$last/scripts/prepare.sh" "$last/scripts/link-framework.sh"
  exit 0
fi
if [ "$1 $2" = "rev-parse HEAD" ] && ! "$REAL_GIT" rev-parse --git-dir >/dev/null 2>&1; then
  echo fake; exit 0
fi
exec "$REAL_GIT" "$@"
'''


class PrepareEgress(unittest.TestCase):
    def run_gate(self, pypi_ok):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            bin_ = tmp / 'bin'
            bin_.mkdir()
            log = tmp / 'log'
            scripts = {
                'git': FAKE_GIT,
                'curl': f'#!/bin/sh\nexit {0 if pypi_ok else 22}\n',
                'cargo': '#!/bin/sh\necho "cargo $*" >> "$LOG"\n',
            }
            for name, body in scripts.items():
                (bin_ / name).write_text(body)
                (bin_ / name).chmod(0o755)
            real_git = subprocess.run(['sh', '-c', 'command -v git'], capture_output=True,
                                      text=True, check=True).stdout.strip()
            env = dict(os.environ, PATH=f'{bin_}:{os.environ["PATH"]}', LOG=str(log),
                       REAL_GIT=real_git, CI_TOOLS=str(tmp / 'tools'))
            out = subprocess.run(['bash', str(ROOT / 'ci' / 'plugins.sh')], env=env,
                                 capture_output=True, text=True)
            self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
            return log.read_text().splitlines(), out.stdout

    def test_refused_pypi_lints_without_splinter(self):
        log, out = self.run_gate(pypi_ok=False)
        self.assertNotIn('prepared', log)
        self.assertIn('::warning::pypi.org is refused', out)
        [cargo] = [l for l in log if l.startswith('cargo ')]
        self.assertIn('--exclude stave-splinter-vst3 --exclude stave-plugins-conformance', cargo)

    def test_reachable_pypi_prepares_and_lints_everything(self):
        log, _ = self.run_gate(pypi_ok=True)
        self.assertEqual(log[0], 'prepared')
        [cargo] = [l for l in log if l.startswith('cargo ')]
        self.assertEqual(cargo, 'cargo clippy --workspace --all-targets -- -D warnings')


if __name__ == '__main__':
    unittest.main()
