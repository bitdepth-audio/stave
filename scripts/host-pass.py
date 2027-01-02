#!/usr/bin/env python3
"""The host pass (FRAMEWORK.md F-DAW): play each plugin's case in a DAW and
record the cell in compat/ (compat/README.md is the schema).

    scripts/host-pass.py reaper [--reaper BIN] --stave BIN --bundles DIR \\
        --format clap|vst3 --plugins-version REV --run ctrl:run/… \\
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
paths: nothing a previous cell did is seen by the next.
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
import time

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
    ap.add_argument('host', choices=['reaper'])
    ap.add_argument('--reaper', help='the REAPER binary (default: $REAPER)')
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
    host = Reaper(args.reaper)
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
