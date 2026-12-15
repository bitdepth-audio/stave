#!/usr/bin/env python3
"""Sync branch A to a build host, build, sync branch B, build: B's build is B.

A copy that keeps the sender's mtimes (rsync -a, cp -a, here copytree) can leave a changed
source older than the host's last build, and cargo then links the crate it
built from the other branch (2026-12-13: stave-raster from another branch,
an E0046 that did not exist). offload.sh syncs by content, so every changed
file is newer than any build. Runs the real offload.sh against a fake ssh
host (this machine, a separate home), one slot so both jobs share a target.
"""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parents[1]
OFFLOAD = SCRIPTS / 'offload.sh'
# Older than any build: what a sender's checkout can carry through rsync -a.
OLD = 1_600_000_000

SSH = '''#!/usr/bin/env python3
import os, subprocess, sys
args = sys.argv[1:]
while args and args[0].startswith('-'):
    args = args[2:] if args[0] in ('-l', '-p', '-o', '-i') else args[1:]
os.chdir(os.environ['HOME'])
sys.exit(subprocess.run(['bash', '-c', ' '.join(args[1:])]).returncode)
'''

# Same length in both branches, so no check by size can tell them apart.
RASTER = 'pub fn width() -> u32 {{ {} }}\n'


def git(repo, *args):
    subprocess.run(['git', '-C', str(repo), *args], check=True, capture_output=True)


@unittest.skipUnless(shutil.which('cargo'), 'needs cargo')
class SyncTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        repo = self.repo = self.tmp / 'stave'
        (repo / 'raster/src').mkdir(parents=True)
        (repo / 'app/src').mkdir(parents=True)
        (repo / 'Cargo.toml').write_text('[workspace]\nmembers = ["raster", "app"]\nresolver = "2"\n')
        (repo / '.gitignore').write_text('/target/\n')
        (repo / 'raster/Cargo.toml').write_text('[package]\nname = "raster"\nversion = "0.1.0"\nedition = "2021"\n')
        (repo / 'app/Cargo.toml').write_text(
            '[package]\nname = "app"\nversion = "0.1.0"\nedition = "2021"\n\n'
            '[dependencies]\nraster = { path = "../raster" }\n')
        (repo / 'app/src/main.rs').write_text('fn main() {\n    println!("width {}", raster::width());\n}\n')
        git(repo, 'init', '-q', '-b', 'a')
        git(repo, 'config', 'user.email', 'test@example.com')
        git(repo, 'config', 'user.name', 'test')
        self.commit('a', 1)
        git(repo, 'checkout', '-q', '-b', 'b')
        self.commit('b', 2)
        git(repo, 'checkout', '-q', 'a')

        self.home = self.tmp / 'home'
        (self.home / '.cargo').mkdir(parents=True)
        (self.home / '.cargo/env').write_text('')
        # offload.sh sources the environment each host declares.
        (self.tmp / 'config/fleet').mkdir(parents=True)
        (self.tmp / 'config/fleet/offload-environments.tsv').write_text('mini\t.cargo/env\n')
        bin_dir = self.tmp / 'bin'
        bin_dir.mkdir()
        (bin_dir / 'ssh').write_text(SSH)
        (bin_dir / 'ssh').chmod(0o755)
        cargo_home = os.environ.get('CARGO_HOME') or str(Path.home() / '.cargo')
        rustup_home = os.environ.get('RUSTUP_HOME') or str(Path.home() / '.rustup')
        self.env = {k: v for k, v in os.environ.items()
                    if not k.startswith(('STAVE_', 'CARGO_TARGET', 'GIT_'))}
        self.env.update(PATH=f'{bin_dir}:{os.environ["PATH"]}', HOME=str(self.home),
            CARGO_HOME=cargo_home, RUSTUP_HOME=rustup_home, CARGO_TERM_COLOR='never',
            XDG_STATE_HOME=str(self.tmp / 'state'), XDG_CONFIG_HOME=str(self.tmp / 'config'),
            XDG_CACHE_HOME=str(self.tmp / 'cache'))

    def commit(self, branch, width):
        (self.repo / 'raster/src/lib.rs').write_text(RASTER.format(width))
        git(self.repo, 'add', '-A')
        git(self.repo, 'commit', '-q', '-m', branch)

    def age(self):
        """Every source in the checkout as old as rsync -a can make it."""
        for path in self.repo.rglob('*'):
            if '.git' not in path.parts and path.is_file() and not path.is_symlink():
                os.utime(path, (OLD, OLD))

    def offload(self, sync, commit=None):
        env = dict(self.env, STAVE_OFFLOAD_SYNC=sync)
        if commit:
            env['STAVE_OFFLOAD_COMMIT'] = commit
        result = subprocess.run(['bash', str(OFFLOAD), 'mini:1', '--', 'cargo', 'run', '-q', '-p', 'app'],
            cwd=self.repo, env=env, text=True, capture_output=True, stdin=subprocess.DEVNULL, timeout=300)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout.strip()

    def test_a_copy_keeping_mtimes_links_the_other_branch(self):
        # The hazard this guards against, so the checks below mean something.
        tree = self.tmp / 'stave-check'
        target = str(self.tmp / 'shared-target')

        def sync_and_build():
            self.age()
            shutil.copytree(self.repo, tree, ignore=shutil.ignore_patterns('.git'), dirs_exist_ok=True)
            os.utime(tree / 'app/src/main.rs')  # "touching only tools/bitdepth-daw"
            return subprocess.run(['cargo', 'run', '-q', '-p', 'app'], cwd=tree, check=True, text=True,
                capture_output=True, env=dict(self.env, CARGO_TARGET_DIR=target)).stdout.strip()

        self.assertEqual(sync_and_build(), 'width 1')
        git(self.repo, 'checkout', '-q', 'b')
        self.assertEqual(sync_and_build(), 'width 1', 'cargo no longer trusts mtimes: update this test')

    def check_branches_never_mix(self, sync):
        self.age()
        self.assertEqual(self.offload(sync), 'width 1')
        git(self.repo, 'checkout', '-q', 'b')
        self.age()
        self.assertEqual(self.offload(sync), 'width 2')
        # A commit, whatever the working tree holds, and back again.
        self.assertEqual(self.offload(sync, 'a'), 'width 1')
        self.assertEqual(self.offload(sync, 'b'), 'width 2')
        self.assertEqual(self.offload(sync, 'a'), 'width 1')
        # The commit's temporary worktree is gone afterwards.
        listed = subprocess.run(['git', '-C', str(self.repo), 'worktree', 'list'],
            check=True, text=True, capture_output=True).stdout
        self.assertEqual(len(listed.splitlines()), 1, listed)

    def test_tar_transport(self):
        self.check_branches_never_mix('tar')

    @unittest.skipUnless(shutil.which('rsync'), 'needs rsync')
    def test_rsync_transport(self):
        self.check_branches_never_mix('rsync')


if __name__ == '__main__':
    unittest.main()
