#!/usr/bin/env python3
"""The host pass (FRAMEWORK.md F-DAW): play each plugin's case in a DAW and
record the cell in compat/ (compat/README.md is the schema).

    scripts/host-pass.py reaper|bloom [--reaper BIN] [--bloom BIN] --stave BIN \\
        --bundles DIR --format clap|vst3 --plugins-version REV --run ctrl:run/… \\
        [--plugin SLUG …] [--compat compat] [--work DIR]

BUNDLES holds one bundle per plugin, named by its slug: kiln.clap,
kiln.vst3 (scripts/host-pass/linux.sh stages them from stave-plugins).
For each one, in its own work directory: `stave compat case` and
`stave compat reference` (stave-host's bounce of the case), then the host
plays the case through the seven steps (scan, instantiate, editor,
automate, state, bounce, unload), then `stave compat compare` nulls the
host's bounce against the reference. A failing cell is played once more
and both attempts are kept. The cell's result and evidence (the host's
log, the diff, the residual) are written under compat/, and matrix.json
is merged again.

REAPER runs as a ReaScript (scripts/host-pass/reaper.lua) under Xvfb,
from a fresh configuration each time, with only the one plugin on its
paths: nothing a previous cell did is seen by the next. Bloom runs the
same way (its window under Xvfb, a fresh HOME, profile and project), each
step asked for over its local API.
"""
import argparse
import datetime
import json
import os
from pathlib import Path
import platform
import shutil
import signal
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / 'scripts'))
import compat  # noqa: E402

# Seconds a host gets for the whole pass of one plugin before the step it
# is in fails as a timeout.
HOST_TIMEOUT = 240
# The host log kept as evidence: its last bytes, so the cell stays under
# compat's cap with the diff and the residual (96 KB).
LOG_TAIL = 60 * 1024
# REAPER's RENDER_FORMAT for WAV, 32-bit float: the sink's id ('evaw'),
# the bit depth (32) and its flags, base64.
REAPER_WAV_F32 = 'ZXZhdyAAAQ=='
REAPER_PREFIX = {'clap': 'CLAP', 'vst3': 'VST3'}


def os_name():
    return {'Linux': 'linux', 'Darwin': 'macos', 'Windows': 'windows'}[platform.system()]


def os_version():
    if platform.system() == 'Linux':
        try:
            for line in Path('/etc/os-release').read_text().splitlines():
                if line.startswith('PRETTY_NAME='):
                    return line.split('=', 1)[1].strip('"')
        except OSError:
            pass
        return f'Linux {platform.release()}'
    if platform.system() == 'Darwin':
        return f'macOS {platform.mac_ver()[0]}'
    return f'{platform.system()} {platform.release()}'


def lua(value):
    """A Python value as a Lua literal."""
    if value is None:
        return 'nil'
    if isinstance(value, bool):
        return 'true' if value else 'false'
    if isinstance(value, (int, float)):
        return repr(value)
    if isinstance(value, str):
        # Lua reads UTF-8 bytes as written; only the quote, the backslash
        # and control bytes need escapes (\ddd, decimal).
        return '"' + ''.join(
            f'\\{ord(c):03d}' if c in '"\\' or ord(c) < 32 or ord(c) == 127 else c
            for c in value) + '"'
    if isinstance(value, (list, tuple)):
        return '{' + ', '.join(lua(v) for v in value) + '}'
    return '{' + ', '.join(f'{k} = {lua(v)}' for k, v in value.items()) + '}'


def stave(args, log):
    """Run the stave CLI; (ok, its output)."""
    p = subprocess.run(args, capture_output=True, text=True)
    text = (p.stdout + p.stderr).strip()
    log.write(f'$ {" ".join(map(str, args))}\n{text}\n')
    return p.returncode == 0, text


def midi_velocity(v):
    return max(1, min(127, round(v * 127)))


class Reaper:
    host = 'reaper'

    def __init__(self, binary):
        self.binary = Path(binary or os.environ.get('REAPER', ''))
        if not binary and not os.environ.get('REAPER') or not self.binary.is_file():
            sys.exit(f'host-pass: no REAPER at {self.binary} (--reaper, or REAPER from '
                     '`ci/tools.sh install reaper` and `ci/tools.sh run`)')
        self._version = None

    def version(self):
        return self._version or ''

    def play(self, bundle, fmt, case, work, log):
        """Play the case in REAPER: the steps it recorded and how it ended."""
        plugins = work / 'plugins'
        plugins.mkdir()
        (plugins / bundle.name).symlink_to(bundle.resolve())
        config = work / 'reaper'
        config.mkdir()
        (config / 'reaper.ini').write_text(
            '[REAPER]\n'
            f'clap_path_linux-x86_64={plugins}\n'
            f'vstpath={plugins}\n'
            # no "a newer version" prompt, no splash
            'verchk=0\n'
            'splashimage=\n')
        a = case['automation']
        job = {
            'dir': str(work),
            'steps': str(work / 'steps.tsv'),
            'version_file': str(work / 'version.txt'),
            'plugin': case['plugin'],
            'prefix': REAPER_PREFIX[fmt],
            'sample_rate': case['sample_rate'],
            'seconds': case['seconds'],
            'tail_seconds': case['tail_seconds'],
            'channels': case['outputs'],
            'render_format': REAPER_WAV_F32,
            'stimulus': str(work / 'stimulus.wav') if case.get('stimulus') else None,
            'notes': [{'key': n['key'], 'velocity': midi_velocity(n['velocity']),
                       'on_s': n['on_s'], 'off_s': n['off_s']} for n in case.get('notes', [])],
            'param': a['param'],
            # REAPER's envelope of a CLAP param holds the param's own value
            # (its range is the plugin's); a VST3 param's, the normalized one.
            'points': [[p['frame'], p['value'] if fmt == 'clap' else p['normalized']]
                       for p in a['points']],
        }
        (work / 'job.lua').write_text('return ' + lua(job) + '\n')
        home = work / 'home'
        home.mkdir()
        env = dict(os.environ, HOME=str(home), HOST_PASS_JOB=str(work / 'job.lua'))
        argv = ['xvfb-run', '-a', '-s', '-screen 0 1280x1024x24', str(self.binary),
                '-nosplash', '-new', '-cfgfile', str(config / 'reaper.ini'),
                str(ROOT / 'scripts/host-pass/reaper.lua')]
        log.write(f'$ {" ".join(argv)}\n')
        log.flush()
        # Its own process group: a timeout ends REAPER and Xvfb with xvfb-run.
        p = subprocess.Popen(argv, env=env, stdout=log, stderr=subprocess.STDOUT,
                             start_new_session=True)
        try:
            code = p.wait(timeout=HOST_TIMEOUT)
            ended = None if code == 0 else f'REAPER exited with {code}'
        except subprocess.TimeoutExpired:
            ended = f'REAPER did not finish in {HOST_TIMEOUT} s'
        finally:
            try:
                os.killpg(p.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            p.wait()
        v = work / 'version.txt'
        if v.is_file():
            self._version = v.read_text().strip()
        return read_steps(work / 'steps.tsv'), ended


class Bloom:
    """Bloom (tools/bitdepth-daw) over its local API: `bitdepth open
    --no-audio` (an offline bounce needs no device), a fresh HOME whose
    ~/.clap or ~/.vst3 holds only the one plugin, and its own profile and
    project. Every step is asked for over HTTP and checked against what
    Bloom then reports (/api/state, /api/plugin, /api/ui).

    Its window is open for the editor step, which opens the plugin's own
    editor in the dock. On Linux the window is an X11 one under Xvfb
    (plugin editors are X11 windows), with what it needs beyond the
    session image from `ci/tools.sh install bloom-window`: its libraries
    (BLOOM_WINDOW_LIBS) and Mesa's EGL vendor file (BLOOM_EGL_VENDORS)."""
    host = 'bloom'
    # Seconds a step waits for Bloom to show what it was asked for.
    WAIT = 30

    def __init__(self, binary):
        self.binary = Path(binary or os.environ.get('BLOOM', ''))
        if not self.binary.is_file():
            sys.exit(f'host-pass: no Bloom at {self.binary} (--bloom, or BLOOM: '
                     'cargo build --release -p bitdepth-daw --bin bitdepth)')
        toml = (ROOT / 'tools/bitdepth-daw/Cargo.toml').read_text()
        version = next(l.split('"')[1] for l in toml.splitlines() if l.startswith('version'))
        rev = subprocess.run(['git', '-C', str(ROOT), 'rev-parse', '--short=8', 'HEAD'],
                             capture_output=True, text=True).stdout.strip()
        self._version = f'{version} (stave {rev})' if rev else version

    def version(self):
        return self._version

    def command(self, work, environ, os_name):
        """The command line and environment Bloom starts with for a cell
        in `work`, on `os_name`."""
        home = work / 'home'
        argv = [str(self.binary), 'open', '--no-audio', '--port', '0',
                '--profile', str(work / 'profile'), '--project', str(work / 'project')]
        env = dict(environ, HOME=str(home), XDG_CONFIG_HOME=str(home / '.config'),
                   XDG_DATA_HOME=str(home / '.local/share'))
        if os_name == 'linux':
            argv = ['xvfb-run', '-a', '-s', '-screen 0 1280x1024x24'] + argv
            libs = environ.get('BLOOM_WINDOW_LIBS')
            if libs:
                env['LD_LIBRARY_PATH'] = ':'.join(
                    p for p in (libs, environ.get('LD_LIBRARY_PATH')) if p)
            if environ.get('BLOOM_EGL_VENDORS'):
                env['__EGL_VENDOR_LIBRARY_DIRS'] = environ['BLOOM_EGL_VENDORS']
        return argv, env

    def play(self, bundle, fmt, case, work, log):
        """Play the case in Bloom: the steps it recorded and how it ended."""
        home = work / 'home'
        (home / f'.{fmt}').mkdir(parents=True)
        (home / f'.{fmt}' / bundle.name).symlink_to(bundle.resolve())
        argv, env = self.command(work, os.environ, os_name())
        log.write(f'$ {" ".join(argv)}\n')
        log.flush()
        # Its own process group: the end of the cell ends Bloom and Xvfb.
        p = subprocess.Popen(argv, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                             start_new_session=True)
        api = {}
        ready = threading.Event()

        def pump():
            for raw in p.stdout:
                line = raw.decode(errors='replace')
                log.write(line)
                log.flush()
                if 'Bloom engine API at ' in line and not ready.is_set():
                    api['url'] = line.split('Bloom engine API at ', 1)[1].strip()
                    ready.set()
            ready.set()

        reader = threading.Thread(target=pump, daemon=True)
        reader.start()
        steps, ended = [], None
        try:
            if not ready.wait(self.WAIT * 2) or 'url' not in api:
                code = p.poll()
                ended = (f'Bloom exited with {code} before its API answered' if code is not None
                         else f'Bloom\'s API did not answer in {self.WAIT * 2} s')
            else:
                ended = BloomCell(api['url'], bundle, fmt, case, work, log, steps,
                                  started=time.monotonic()).run()
        finally:
            try:
                os.killpg(p.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            p.wait()
            reader.join(5)
        return steps, ended


# The song's tempo in Bloom: stave-host's reference (TransportConfig) and
# REAPER's new project both play at 120, and a tempo-synced plugin hears it.
BLOOM_BPM = 120.0


def beats(seconds):
    return seconds * BLOOM_BPM / 60.0


def held_points(points, rate):
    """The case's points as Bloom envelope points, [beat, normalized], at
    BLOOM_BPM. Bloom's envelope is straight between points, played
    sample by sample; the case holds each value for its block. So each
    value is written twice, at its block's start and again at the next
    block's start, where the next value takes over."""
    out = []
    for i, p in enumerate(points):
        out.append([beats(p['frame'] / rate), p['normalized']])
        if i + 1 < len(points):
            out.append([beats(points[i + 1]['frame'] / rate), p['normalized']])
    return out


class BloomFailed(Exception):
    pass


class BloomCell:
    """One pass of the seven steps against a running Bloom at `url`."""

    def __init__(self, url, bundle, fmt, case, work, log, steps, started):
        self.url, self.bundle, self.fmt, self.case = url, bundle, fmt, case
        self.work, self.log, self.steps, self.started = work, log, steps, started
        self.rate = case['sample_rate']
        self.track = self.uid = self.index = None

    # ------------------------------------------------------------ the API

    def call(self, method, path, query=None, body=None, timeout=120):
        url = self.url + path + ('?' + urllib.parse.urlencode(query) if query else '')
        data = json.dumps(body).encode() if body is not None else (b'' if method == 'POST' else None)
        req = urllib.request.Request(url, data=data, method=method)
        if body is not None:
            req.add_header('Content-Type', 'application/json')
        try:
            with urllib.request.urlopen(req, timeout=timeout) as r:
                text = r.read().decode()
        except urllib.error.HTTPError as e:
            text = e.read().decode(errors='replace')
            self.log.write(f'# {method} {path} {str(query or "")[:300]} → {e.code} {text[:400]}\n')
            try:
                why = json.loads(text).get('error', text)
            except (ValueError, AttributeError):
                why = text
            raise BloomFailed(f'{method} {path}: {e.code} {str(why)[:300]}')
        except (urllib.error.URLError, OSError) as e:
            raise BloomFailed(f'{method} {path}: {e}')
        self.log.write(f'# {method} {path} {str(query or "")[:300]} → 200\n')
        try:
            return json.loads(text)
        except ValueError:
            return text

    def state(self):
        return self.call('GET', '/api/state')

    def wait(self, what, probe, seconds=Bloom.WAIT):
        """Poll `probe` until it answers something true; fail naming `what`."""
        end = time.monotonic() + seconds
        while True:
            got = probe()
            if got:
                return got
            if time.monotonic() > end:
                raise BloomFailed(f'{what}: not after {seconds} s')
            time.sleep(0.2)

    def track_of(self, s):
        return next((t for t in s['tracks'] if t['id'] == self.track), None)

    def params(self):
        return self.call('GET', '/api/plugin', {'uid': self.uid})['params']

    # ---------------------------------------------------------- the steps

    def run(self):
        for name in compat.STEPS:
            t0 = time.monotonic()
            try:
                message = getattr(self, 'step_' + name)()
                result = 'pass'
            except BloomFailed as e:
                message, result = str(e), 'fail'
            ms = round((time.monotonic() - t0) * 1000)
            self.steps.append({'step': name, 'result': result, 'ms': ms,
                               'message': message.replace('\t', ' ').replace('\n', ' ')})
            self.log.write(f'# step {name}: {result} {message}\n')
            self.log.flush()
            if time.monotonic() - self.started > HOST_TIMEOUT:
                return f'Bloom did not finish in {HOST_TIMEOUT} s'
        return None

    def step_scan(self):
        # The offline device opens just after the API answers; a scan
        # before it is refused.
        self.wait('the offline audio device to open',
                  lambda: (self.state().get('device') or {}).get('state') == 'open')
        # Bloom scans the plugin folders as it starts (HOME's holds only
        # this plugin); the catalog id is the bundle's path, a VST3's
        # class after it.
        mine = os.path.realpath(self.home_bundle())
        listed = self.call('GET', '/api/plugins')
        p = next((p for p in listed
                  if os.path.realpath(p['id'].split('#')[0].split('::')[0]) == mine), None)
        if p is None:
            raise BloomFailed(f'{self.bundle.name} is not in /api/plugins '
                              f'({len(listed)} listed: {[q["id"] for q in listed][:4]})')
        self.plugin = p
        return f'{p.get("name")} ({p.get("format", self.fmt)})'

    def home_bundle(self):
        return self.work / 'home' / f'.{self.fmt}' / self.bundle.name

    def step_instantiate(self):
        case = self.case
        self.call('POST', '/api/transport', {'bpm': BLOOM_BPM, 'loop': 'off', 'metronome': 'off'})
        before = {t['id'] for t in self.state()['tracks']}
        if case.get('stimulus'):
            self.call('POST', '/api/import', {'track': 'new', 'file': str(self.work / 'stimulus.wav'),
                                              'beat': 0})
        else:
            self.call('POST', '/api/track', {'kind': 'midi'})
        new = [t['id'] for t in self.state()['tracks'] if t['id'] not in before]
        if len(new) != 1:
            raise BloomFailed(f'expected one new track, found {len(new)}')
        self.track = new[0]
        self.call('POST', '/api/rename', {'track': self.track, 'name': 'host-pass'})
        if not case.get('stimulus'):
            length = beats(case['seconds'] + case['tail_seconds'])
            notes = ','.join(f'{beats(n["on_s"])!r}:{beats(n["off_s"] - n["on_s"])!r}:{n["key"]}:'
                             f'{n["velocity"]!r}'
                             for n in case['notes'])
            self.call('POST', '/api/midi', {'track': self.track, 'start': 0, 'beats': length,
                                            'notes': notes})
        had = {i['uid'] for i in self.track_of(self.state())['inserts']}
        self.call('POST', '/api/plugin', {'track': self.track, 'add': self.plugin['id']})
        inserts = [i for i in self.track_of(self.state())['inserts'] if i['uid'] not in had]
        if len(inserts) != 1:
            raise BloomFailed(f'expected the plugin on the track, found {len(inserts)} new inserts')
        self.uid = inserts[0]['uid']
        params = self.wait('the plugin\'s parameters', self.params)
        want = self.case['automation']['id']
        self.index = next((p['index'] for p in params if p.get('id') == want), None)
        if self.index is None:
            raise BloomFailed(f'no parameter with id {want} ({self.case["automation"]["param"]})')
        return f'insert {self.uid} on track {self.track}, {len(params)} params'

    def step_editor(self):
        self.call('POST', '/api/select', {'track': self.track})
        self.call('POST', '/api/ui', {'do': 'expand:' + str(self.uid)})

        def face():
            dock = self.call('GET', '/api/ui').get('dock') or {}
            return next((f for f in dock.get('faces', []) if f.get('uid') == self.uid), None)
        f = self.wait('the plugin\'s editor in the dock (/api/ui)', face)
        if 'faceless' in f:
            raise BloomFailed(f['faceless'])
        self.call('POST', '/api/ui', {'do': 'shrink'})
        w, h = f.get('natural', [0, 0])
        return f'opened {w:g}x{h:g} ({f.get("sizing")}), shrunk back to the row'

    def step_automate(self):
        a = self.case['automation']
        out = held_points(a['points'], self.rate)
        self.points = out
        self.call('POST', '/api/script', body={
            'code': 'daw.requireTrack(args.track).automate(args.param, args.points);',
            'args': {'track': self.track, 'param': f'plugin:{self.uid}:{self.index}',
                     'points': out}})
        env = self.envelope(self.state())
        if env is None or len(env['points']) != len(out):
            raise BloomFailed(f'{len(out)} points written, '
                              f'{0 if env is None else len(env["points"])} read back')
        return f'{a["param"]} (param {self.index}): {len(out)} points'

    def envelope(self, s):
        t = self.track_of(s)
        want = {'plugin': {'insert': self.uid, 'index': self.index}}
        for e in (t or {}).get('automation', []):
            if e.get('param') in (want, f'plugin:{self.uid}:{self.index}'):
                return e
        return None

    def step_state(self):
        # (a meter, read-only, moves by itself)
        before = [round(p['value'], 6) for p in self.params() if not p.get('read_only')]
        saved = self.work / 'saved'
        self.call('POST', '/api/project/save-as', {'dir': str(saved)})
        blank = self.work / 'blank'
        self.call('POST', '/api/project/new', {'dir': str(blank)})
        self.wait('a new project', lambda: self.in_folder(blank))
        self.call('POST', '/api/project/open', {'dir': str(saved)})

        def reopened():
            if not self.in_folder(saved):
                return None
            t = self.track_of(self.state())
            return t and t['inserts'] and t['inserts'][0]['uid']
        self.uid = self.wait('the saved project reopened with its plugin', reopened)
        after = [round(p['value'], 6) for p in self.wait('the reopened plugin\'s parameters',
                                                         self.params) if not p.get('read_only')]
        if after != before:
            moved = [i for i, (a, b) in enumerate(zip(before, after)) if a != b]
            raise BloomFailed(f'{len(before)} params saved, {len(after)} reopened; '
                              f'changed: {moved[:8]}')
        env = self.envelope(self.state())
        n = 0 if env is None else len(env['points'])
        if n != len(self.points):
            raise BloomFailed(f'the envelope reopened with {n} points of {len(self.points)}')
        return f'{len(after)} params and {n} envelope points round-trip'

    def in_folder(self, folder):
        now = self.state().get('folder') or ''
        return os.path.realpath(now) == os.path.realpath(folder)

    def step_bounce(self):
        seconds = self.case['seconds'] + self.case['tail_seconds']
        folder = self.work / 'export'
        query = {'range': f'0:{beats(seconds)!r}', 'main': 'off', 'stems': 'on', 'format': '32f',
                 'normalize': 'none', 'folder': str(folder)}

        def export():
            # Refused (409) while a plugin is still loading, as after a reopen.
            try:
                return self.call('POST', '/api/export', query, timeout=HOST_TIMEOUT)
            except BloomFailed as e:
                if 'still loading' in str(e):
                    return None
                raise
        out = self.wait('the export (plugins still loading)', export)
        # A stem a track, named after it: the template's own tracks are
        # empty, and this one is renamed `host-pass` when it is made.
        files = [Path(f) for f in out.get('files', []) if 'host-pass' in Path(f).name]
        if len(files) != 1:
            raise BloomFailed(f'expected one host-pass stem, the export wrote '
                              f'{[Path(f).name for f in out.get("files", [])]}')
        shutil.copyfile(files[0], self.work / 'bounce.wav')
        return f'{seconds:g} s stem, 32-bit float'

    def step_unload(self):
        self.call('POST', '/api/plugin', {'uid': self.uid, 'op': 'remove'})
        left = [i['uid'] for i in self.track_of(self.state())['inserts']]
        if self.uid in left:
            raise BloomFailed(f'insert {self.uid} still on the track')
        return f'insert {self.uid} removed'


def read_steps(path):
    steps = []
    if path.is_file():
        for line in path.read_text().splitlines():
            step, result, ms, message = (line.split('\t') + [''] * 4)[:4]
            steps.append({'step': step, 'result': result, 'ms': int(ms), 'message': message})
    return steps


def complete(steps, ended):
    """Every step, in order: a step the host never finished fails with how
    it ended, and those after a failure are skipped."""
    done = {s['step']: s for s in steps}
    out, failed = [], False
    for name in compat.STEPS:
        if name in done and not failed:
            out.append(done[name])
            failed = done[name]['result'] == 'fail'
        elif not failed:
            out.append({'step': name, 'result': 'fail', 'ms': 0,
                        'message': ended or 'the host stopped before this step'})
            failed = True
        else:
            out.append({'step': name, 'result': 'skipped', 'ms': 0, 'message': ''})
    return out


def attempt(host, stave_bin, bundle, fmt, work, log):
    """One attempt at a cell: (steps, files kept as evidence)."""
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)
    case_file = work / 'case.json'
    ok, text = stave([stave_bin, 'compat', 'case', bundle.resolve(), '--out', case_file], log)
    if not ok:
        return None, f'no case: {text.splitlines()[-1] if text else "stave compat case failed"}', {}
    ok, text = stave([stave_bin, 'compat', 'reference', bundle.resolve(), '--case', case_file,
                      '--out', work / 'reference.wav', '--stimulus', work / 'stimulus.wav'], log)
    if not ok:
        return None, f'no reference: {text.splitlines()[-1] if text else "stave compat reference failed"}', {}
    case = json.loads(case_file.read_text())
    started = time.monotonic()
    steps, ended = host.play(bundle, fmt, case, work, log)
    log.write(f'# {host.host} took {time.monotonic() - started:.1f} s\n')
    steps = complete(steps, ended)
    files = {}
    bounce = next(s for s in steps if s['step'] == 'bounce')
    if bounce['result'] == 'pass':
        t0 = time.monotonic()
        ok, text = stave([stave_bin, 'compat', 'compare', work / 'reference.wav', work / 'bounce.wav',
                          '--case', case_file, '--out', work / 'diff.json',
                          '--residual', work / 'residual.wav', '--quiet'], log)
        bounce['ms'] += round((time.monotonic() - t0) * 1000)
        if (work / 'diff.json').is_file():
            d = json.loads((work / 'diff.json').read_text())
            files['diff.json'] = work / 'diff.json'
            summary = (f'residual peak {d["residual_peak_dbfs"]:.1f} dBFS, '
                       f'{d["residual_db"]:.1f} dB under the reference, offset {d["offset"]}')
            ok = ok and d['pass']
            if not ok:
                # (no residual is measured when the null stops short: NaN, length)
                summary = '; '.join(d['reasons']) + (f' ({summary})' if d['frames_compared'] else '')
            bounce['message'] = summary
        else:
            ok = False
            bounce['message'] = f'compare failed: {text.splitlines()[-1] if text else "no diff"}'
        # The residual is evidence of a failure; a pass's is silence.
        if not ok and (work / 'residual.wav').is_file():
            files['residual.wav'] = work / 'residual.wav'
        if not ok:
            bounce['result'] = 'fail'
    return steps, None, files


def tail(path, limit):
    data = path.read_bytes() if path.is_file() else b''
    if len(data) > limit:
        cut = data[-limit:]
        data = b'[... the log\'s first %d bytes are cut ...]\n' % (len(data) - limit) + cut[cut.find(b'\n') + 1:]
    return data


def portable_log(data, tools=os.environ.get('CI_TOOLS')):
    """Hide the run-local ci-tools directory from checked-in host evidence."""
    if not tools:
        return data
    return data.replace(os.fsencode(tools.rstrip('/') + '/'), b'<ci-tools>/')


def run_cell(host, args, slug, fmt):
    bundle = Path(args.bundles) / f'{slug}.{fmt}'
    root = Path(args.compat)
    where = f'{host.host}/{os_name()}/{fmt}/{slug}'
    work_root = Path(args.work) / host.host / fmt / slug
    attempts = []
    for n in range(2):
        work = work_root / f'attempt-{n + 1}'
        work.parent.mkdir(parents=True, exist_ok=True)
        log_path = work_root / f'attempt-{n + 1}.log'
        with open(log_path, 'w') as log:
            steps, untested, files = attempt(host, args.stave, bundle, fmt, work, log)
        result = 'untested' if steps is None else compat.verdict(steps)
        attempts.append((result, steps, untested, files, log_path))
        print(f'{where}: attempt {n + 1}: {result}'
              + (f' ({untested})' if untested else '')
              + ''.join(f'\n  {s["step"]}: {s["result"]} {s["message"]}' for s in steps or []
                        if s['result'] != 'pass' or s['step'] == 'bounce'), flush=True)
        if result != 'fail':
            break
    result, steps, untested, files, log_path = attempts[-1]
    evidence = root / f'evidence/{where}'
    if evidence.exists():
        shutil.rmtree(evidence)
    evidence.mkdir(parents=True)
    (evidence / 'host.log').write_bytes(portable_log(tail(log_path, LOG_TAIL)))
    for name, path in files.items():
        shutil.copyfile(path, evidence / name)
    record = {
        'schema': compat.SCHEMA,
        'plugin': slug,
        'plugin_version': args.plugins_version,
        'host': host.host,
        'host_version': host.version(),
        'os': os_name(),
        'os_version': os_version(),
        'format': fmt,
        'result': result,
        'steps': steps or [],
        'run': args.run,
        'date': datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%d'),
        'evidence': sorted(f'evidence/{where}/{p.name}' for p in evidence.iterdir()),
    }
    if untested:
        record['reason'] = untested
    if len(attempts) > 1:
        record['attempts'] = [{'result': r, 'steps': s} for r, s, *_ in attempts[:-1]]
    out = root / f'results/{where}.json'
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(compat.dumps(record))
    # A cell's audio is about 10 MB an attempt: keep only a failure's, to
    # look into.
    if result == 'pass':
        shutil.rmtree(work_root, ignore_errors=True)
    return result


def main():
    ap = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    ap.add_argument('host', choices=['reaper', 'bloom'])
    ap.add_argument('--reaper', help='the REAPER binary (default: $REAPER)')
    ap.add_argument('--bloom', help='the Bloom binary, `bitdepth` (default: $BLOOM)')
    ap.add_argument('--stave', required=True, help='the stave CLI')
    ap.add_argument('--bundles', required=True, help='SLUG.clap and SLUG.vst3 for each plugin')
    ap.add_argument('--format', action='append', choices=sorted(REAPER_PREFIX), required=True)
    ap.add_argument('--plugin', action='append', help='only these slugs (default: every bundle)')
    ap.add_argument('--plugins-version', required=True, help='the stave-plugins commit')
    ap.add_argument('--run', required=True, help='the ctrl run recording this')
    ap.add_argument('--compat', default=str(ROOT / 'compat'))
    ap.add_argument('--work', default='/tmp/host-pass')
    args = ap.parse_args()
    if not compat.RUN.match(args.run):
        sys.exit(f'host-pass: --run {args.run!r} is not a ctrl run (ctrl:run/…)')
    host = Reaper(args.reaper) if args.host == 'reaper' else Bloom(args.bloom)
    tally = {}
    for fmt in args.format:
        slugs = args.plugin or sorted(p.name[:-len(fmt) - 1] for p in Path(args.bundles).glob(f'*.{fmt}'))
        for slug in slugs:
            r = run_cell(host, args, slug, fmt)
            tally[r] = tally.get(r, 0) + 1
    root = Path(args.compat)
    print('host-pass: ' + ', '.join(f'{n} {r}' for r, n in sorted(tally.items())))
    problems = compat.merge(root) or compat.check(root)
    for p in problems:
        print(f'host-pass: {p}', file=sys.stderr)
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main())
