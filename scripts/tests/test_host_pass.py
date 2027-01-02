"""The host pass's runner (scripts/host-pass.py) writes cells compat/ accepts.

A host's job is a Lua table REAPER reads: a param name with a middle dot
once made it unreadable, and REAPER sat on the error dialog until the
timeout. Steps a host never finished fail with how it ended, the rest are
skipped; a failing cell is played twice and both attempts are kept.
"""
import http.server
import importlib.util
import json
from pathlib import Path
import shutil
import sys
import tempfile
import threading
import unittest
import urllib.parse
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts'))
spec = importlib.util.spec_from_file_location('host_pass', ROOT / 'scripts' / 'host-pass.py')
host_pass = importlib.util.module_from_spec(spec)
spec.loader.exec_module(host_pass)
compat = host_pass.compat


def passed(*names, ms=5):
    return [{'step': n, 'result': 'pass', 'ms': ms, 'message': ''} for n in names]


class Lua(unittest.TestCase):
    def test_host_log_hides_the_run_local_ci_tools_directory(self):
        # Wherever CI_TOOLS is (a work run's mount, the pipeline's
        # target/ci-tools): the gate's machine-paths rule refuses some.
        raw = b'/src/stave/target/ci-tools/reaper/bin/reaper\n'
        self.assertEqual(host_pass.portable_log(raw, '/src/stave/target/ci-tools/'),
                         b'<ci-tools>/reaper/bin/reaper\n')
        self.assertEqual(host_pass.portable_log(raw, None), raw)

    def test_strings_are_utf8_with_only_lua_escapes(self):
        # Lua has no \\uXXXX escape: the name must be written as its bytes.
        self.assertEqual(host_pass.lua('Output · output'), '"Output · output"')
        self.assertEqual(host_pass.lua('a"b\\c\nd'), '"a\\034b\\092c\\010d"')

    def test_tables(self):
        self.assertEqual(host_pass.lua({'a': [1, 0.5], 'b': None, 'c': True}),
                         '{a = {1, 0.5}, b = nil, c = true}')

    def test_midi_velocity(self):
        self.assertEqual([host_pass.midi_velocity(v) for v in (102 / 127, 1.0, 0.0)], [102, 127, 1])


class Complete(unittest.TestCase):
    def test_every_step_passed(self):
        steps = passed(*compat.STEPS)
        self.assertEqual(host_pass.complete(steps, None), steps)
        self.assertEqual(compat.verdict(steps), 'pass')

    def test_the_step_the_host_died_in_fails_with_how_it_ended(self):
        out = host_pass.complete(passed('scan', 'instantiate'), 'REAPER exited with -11')
        self.assertEqual([s['result'] for s in out],
                         ['pass', 'pass', 'fail', 'skipped', 'skipped', 'skipped', 'skipped'])
        self.assertEqual(out[2]['message'], 'REAPER exited with -11')
        self.assertEqual(compat.verdict(out), 'fail')

    def test_steps_after_a_recorded_failure_are_skipped(self):
        steps = passed('scan') + [{'step': 'instantiate', 'result': 'fail', 'ms': 1, 'message': 'no'}]
        out = host_pass.complete(steps, None)
        self.assertEqual(out[1]['message'], 'no')
        self.assertTrue(all(s['result'] == 'skipped' for s in out[2:]))


class Cell(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.root = self.tmp / 'compat'
        self.root.mkdir()
        (self.root / 'README.md').write_text('')
        self.args = mock.Mock(bundles=str(self.tmp), compat=str(self.root), work=str(self.tmp / 'w'),
                              stave='stave', plugins_version='abc', run='ctrl:run/0123')
        self.host = mock.Mock(host='reaper')
        self.host.version.return_value = '7.86'

    def run_cell(self, attempts):
        it = iter(attempts)

        def attempt(host, stave, bundle, fmt, work, log):
            log.write('the host said this\n')
            steps, untested = next(it)
            files = {}
            if steps:
                work.mkdir(parents=True, exist_ok=True)
                (work / 'diff.json').write_text('{}')
                files['diff.json'] = work / 'diff.json'
            return steps, untested, files

        with mock.patch.object(host_pass, 'attempt', attempt):
            result = host_pass.run_cell(self.host, self.args, 'kiln', 'clap')
        self.assertEqual(compat.merge(self.root), [])
        self.assertEqual(compat.check(self.root), [])
        return result, json.loads((self.root / 'results/reaper/linux/clap/kiln.json').read_text())

    def test_a_pass_is_recorded_once_with_its_evidence(self):
        result, r = self.run_cell([(passed(*compat.STEPS), None)])
        self.assertEqual(result, 'pass')
        self.assertNotIn('attempts', r)
        self.assertEqual(r['evidence'], ['evidence/reaper/linux/clap/kiln/diff.json',
                                         'evidence/reaper/linux/clap/kiln/host.log'])
        self.assertEqual((r['run'], r['host_version'], r['plugin_version']), ('ctrl:run/0123', '7.86', 'abc'))

    def test_a_failure_is_played_again_and_both_are_kept(self):
        failing = host_pass.complete(passed('scan'), 'REAPER exited with 1')
        result, r = self.run_cell([(failing, None), (passed(*compat.STEPS), None)])
        self.assertEqual(result, 'pass')
        self.assertEqual([a['result'] for a in r['attempts']], ['fail'])

    def test_no_case_is_untested_with_the_reason(self):
        result, r = self.run_cell([(None, 'no case: could not open it')])
        self.assertEqual(result, 'untested')
        self.assertEqual(r['reason'], 'no case: could not open it')

    def test_the_summary_names_what_failed(self):
        failing = host_pass.complete(passed('scan'), 'REAPER exited with 1')
        self.run_cell([(failing, None), (failing, None)])
        results, _ = compat.load(self.root)
        self.assertEqual(compat.summary(results), [
            'reaper linux clap: 1 fail',
            '- kiln (reaper linux clap) fails instantiate: REAPER exited with 1'])


class FakeBloom(http.server.BaseHTTPRequestHandler):
    """The part of Bloom's API the driver uses, with one effect catalogued."""
    plugin = ''
    face = {'natural': [400, 300], 'sizing': 'Fixed'}

    def log_message(self, *a):
        pass

    def reply(self, value, code=200):
        body = json.dumps(value).encode()
        self.send_response(code)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        s, path, q = self.server.s, *self.split()
        if path == '/api/state':
            return self.reply({'device': {'state': 'open'}, 'folder': s['folder'],
                               'tracks': s['tracks']})
        if path == '/api/plugins':
            return self.reply([{'id': self.plugin, 'name': 'Kiln', 'format': 'CLAP'}])
        if path == '/api/plugin':
            return self.reply({'params': [
                {'index': 0, 'id': 7, 'value': s['value'], 'read_only': False},
                {'index': 1, 'id': 8, 'value': s['meter'], 'read_only': True}]})
        if path == '/api/ui':
            faces = [dict(self.face, uid=s['expanded'])] if s['expanded'] else []
            return self.reply({'dock': {'faces': faces}})
        self.reply({'error': 'no'}, 404)

    def do_POST(self):
        s, path, q = self.server.s, *self.split()
        body = json.loads(self.rfile.read(int(self.headers.get('Content-Length') or 0)) or b'null')
        s['meter'] += 0.1
        tracks = s['tracks']
        if path == '/api/import':
            tracks.append({'id': 3, 'inserts': [], 'automation': []})
        elif path == '/api/plugin' and 'add' in q:
            tracks[-1]['inserts'].append({'uid': 4})
        elif path == '/api/plugin' and q.get('op') == 'remove':
            tracks[-1]['inserts'] = []
        elif path == '/api/ui' and q['do'].startswith('expand:'):
            s['expanded'] = int(q['do'][7:])
        elif path == '/api/script':
            points = [{'beat': b, 'value': v} for b, v in body['args']['points']]
            tracks[-1]['automation'] = [{'param': body['args']['param'], 'points': points}]
        elif path == '/api/project/save-as':
            s['saved'] = json.loads(json.dumps(tracks))
            s['folder'] = q['dir']
        elif path == '/api/project/new':
            s['tracks'], s['folder'] = [], q['dir']
        elif path == '/api/project/open':
            s['tracks'], s['folder'] = s['saved'], q['dir']
        elif path == '/api/export':
            stem = Path(q['folder']) / 'x - host-pass.wav'
            stem.parent.mkdir(parents=True)
            stem.write_bytes(b'RIFF')
            return self.reply({'files': [str(stem), str(stem.parent / 'x - Audio 1.wav')]})
        self.reply({})

    def split(self):
        u = urllib.parse.urlsplit(self.path)
        return u.path, dict(urllib.parse.parse_qsl(u.query))


class Bloom(unittest.TestCase):
    def setUp(self):
        self.work = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.work, ignore_errors=True)
        bundle = self.work / 'kiln.clap'
        bundle.write_bytes(b'')
        (self.work / 'home/.clap').mkdir(parents=True)
        (self.work / 'home/.clap/kiln.clap').symlink_to(bundle)
        FakeBloom.plugin = str(self.work / 'home/.clap/kiln.clap')
        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), FakeBloom)
        self.server.s = {'tracks': [{'id': 1, 'inserts': [], 'automation': []}], 'folder': '',
                         'value': 0.25, 'meter': 0.0, 'expanded': None}
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.shutdown)
        self.case = {'sample_rate': 48000, 'seconds': 4, 'tail_seconds': 0.5, 'stimulus': True,
                     'automation': {'param': 'drive', 'id': 7, 'points': [
                         {'frame': 0, 'value': 1.0, 'normalized': 0.25},
                         {'frame': 512, 'value': 2.0, 'normalized': 0.5}]}}
        self.bundle = bundle

    def play(self):
        steps, log = [], open(self.work / 'log', 'w')
        self.addCleanup(log.close)
        url = f'http://127.0.0.1:{self.server.server_address[1]}'
        ended = host_pass.BloomCell(url, self.bundle, 'clap', self.case, self.work, log, steps,
                                    started=host_pass.time.monotonic()).run()
        return ended, steps

    def test_each_value_is_held_for_its_block(self):
        self.assertEqual(host_pass.held_points(self.case['automation']['points'], 48000),
                         [[0.0, 0.25], [2 * 512 / 48000, 0.25], [2 * 512 / 48000, 0.5]])

    def test_every_step_passes_against_a_bloom_that_does_what_it_is_asked(self):
        ended, steps = self.play()
        self.assertIsNone(ended)
        self.assertEqual([(s['step'], s['result']) for s in steps],
                         [(n, 'pass') for n in compat.STEPS], steps)
        self.assertIn('3 envelope points round-trip', steps[4]['message'])
        self.assertTrue((self.work / 'bounce.wav').is_file())

    def test_a_plugin_whose_editor_will_not_open_fails_the_editor_step_saying_why(self):
        real = FakeBloom.do_GET

        def faceless(handler):
            if handler.path.startswith('/api/ui'):
                return handler.reply({'dock': {'faces': [
                    {'uid': 4, 'faceless': 'the plugin has no editor'}]}})
            real(handler)
        with mock.patch.object(FakeBloom, 'do_GET', faceless):
            _, steps = self.play()
        self.assertEqual(steps[2]['result'], 'fail')
        self.assertIn('the plugin has no editor', steps[2]['message'])
        out = host_pass.complete(steps, None)
        self.assertEqual(compat.verdict(out), 'fail')

    def test_on_linux_bloom_opens_its_window_under_xvfb_with_the_window_libraries(self):
        bloom = object.__new__(host_pass.Bloom)
        bloom.binary = Path('/b/bitdepth')
        environ = {'PATH': '/bin', 'LD_LIBRARY_PATH': '/alsa',
                   'BLOOM_WINDOW_LIBS': '/w/lib', 'BLOOM_EGL_VENDORS': '/w/egl'}
        argv, env = bloom.command(self.work, environ, 'linux')
        self.assertEqual(argv[:2], ['xvfb-run', '-a'])
        self.assertIn('/b/bitdepth', argv)
        self.assertNotIn('--headless', argv)
        self.assertEqual(env['LD_LIBRARY_PATH'], '/w/lib:/alsa')
        self.assertEqual(env['__EGL_VENDOR_LIBRARY_DIRS'], '/w/egl')
        self.assertEqual(env['HOME'], str(self.work / 'home'))
        argv, env = bloom.command(self.work, {'PATH': '/bin'}, 'macos')
        self.assertEqual(argv[0], '/b/bitdepth')
        self.assertNotIn('LD_LIBRARY_PATH', env)

    def test_a_reopened_plugin_that_lost_a_value_fails_state(self):
        real = FakeBloom.do_POST

        def forget(handler):
            if handler.path.startswith('/api/project/open'):
                handler.server.s['value'] = 0.75
            real(handler)
        with mock.patch.object(FakeBloom, 'do_POST', forget):
            _, steps = self.play()
        self.assertEqual(steps[4]['result'], 'fail')
        self.assertIn('changed: [0]', steps[4]['message'])


class Pipeline(unittest.TestCase):
    def test_the_pipeline_runs_scripts_that_exist(self):
        text = (ROOT / 'ci/host-pass.yaml').read_text()
        for script in ('scripts/host-pass/linux.sh', 'scripts/host-pass/commit.sh'):
            self.assertIn(script, text)
            self.assertTrue((ROOT / script).is_file(), script)
        commit = (ROOT / 'scripts/host-pass/commit.sh').read_text()
        self.assertIn('git add -A -f compat', commit)
        self.assertIn('reaper', text.split('tools.sh, install')[1].split(']')[0])
        linux = (ROOT / 'scripts/host-pass/linux.sh').read_text()
        self.assertIn('HOST_PASS_HOSTS:-reaper bloom', linux)
        self.assertIn('-p bitdepth-daw --bin bitdepth', linux)


if __name__ == '__main__':
    unittest.main()
