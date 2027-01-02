"""A host pass files a compat-fail thread for each new failure, once.

scripts/host-pass/threads.py (bitdepth-audio.work m-b1a0c101, phase e)
posts for the cells the run recorded failing, skips any an open
compat-fail thread names (the hand-filed threads' `{clap,vst3}` and
directory forms too), groups a host's sweeping failure into one thread,
and never floods the board past MAX_THREADS.
"""
import importlib.util
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('threads', ROOT / 'scripts' / 'host-pass' / 'threads.py')
threads = importlib.util.module_from_spec(spec)
spec.loader.exec_module(threads)
compat = threads.compat

RUN = 'ctrl:run/host-pass-2'


def cell(plugin, host='reaper', fmt='clap', failing='bounce', run=RUN, os_='linux'):
    steps = []
    for name in compat.STEPS:
        if failing and compat.STEPS.index(name) > compat.STEPS.index(failing):
            result = 'skipped'
        else:
            result = 'fail' if name == failing else 'pass'
        steps.append({'step': name, 'result': result, 'ms': 5,
                      'message': f'{name} broke' if result == 'fail' else ''})
    return {'plugin': plugin, 'host': host, 'os': os_, 'format': fmt,
            'result': 'fail' if failing else 'pass', 'steps': steps, 'run': run,
            'host_version': '7.86', 'os_version': 'Ubuntu 24.04',
            'plugin_version': 'abcdef1234567', 'date': '2027-01-02',
            'evidence': [f'evidence/{host}/{os_}/{fmt}/{plugin}/host.log']}


def message(ref, text, tags=('work', 'compat-fail'), thread=None):
    return {'ref': ref, 'thread': thread, 'message': {'text': text, 'tags': list(tags)}}


class Named(unittest.TestCase):
    def test_reads_the_forms_hand_filed_threads_use(self):
        text = ('- Cells: compat/results/reaper/linux/{clap,vst3}/alnico.json, and '
                'compat/results/bloom/linux/… for Bloom')
        paths = threads.named(text)
        self.assertIn('results/reaper/linux/clap/alnico.json', paths)
        self.assertIn('results/reaper/linux/vst3/alnico.json', paths)
        self.assertTrue(threads.covers(paths, 'results/bloom/linux/vst3/kiln.json'))
        self.assertFalse(threads.covers(paths, 'results/reaper/linux/clap/kiln.json'))
        self.assertFalse(threads.covers(paths, 'results/bloom/macos/clap/kiln.json'))


class OpenThreads(unittest.TestCase):
    def test_a_thread_is_open_until_a_message_carries_done(self):
        board = {
            ('--tag', 'compat-fail'): [message('m-open', 'a'), message('m-done', 'b'),
                                       message('m-reply', 'c', thread='m-open')],
            ('--thread', 'm-open'): [message('m-open', 'a'), message('r1', 'x', ['progress'])],
            ('--thread', 'm-done'): [message('m-done', 'b'), message('r2', 'y', ['done'])],
        }
        self.assertEqual(threads.open_threads(lambda *a: board[a]), [('m-open', 'a')])


class Plan(unittest.TestCase):
    def test_only_this_runs_failures_not_already_named(self):
        results = [cell('smear'), cell('smear', fmt='vst3'), cell('alnico'),
                   cell('kiln', failing=None), cell('opal', run='ctrl:run/older')]
        open_ = [('m-alnico', 'compat/results/reaper/linux/{clap,vst3}/alnico.json')]
        posts, covered = threads.plan(results, RUN, 'c0ffee' * 7, open_)
        self.assertEqual(covered, [('results/reaper/linux/clap/alnico.json', 'm-alnico')])
        self.assertEqual([k for k, _ in posts], [('reaper', 'linux', 'bounce', 'smear')])
        text = posts[0][1]
        self.assertIn('**Smear fails `bounce` in REAPER on Linux** (CLAP and VST3)', text)
        self.assertIn('compat/results/reaper/linux/vst3/smear.json: `bounce`: bounce broke', text)
        self.assertIn('/blob/' + 'c0ffee' * 7 + '/compat/evidence/reaper/linux/clap/smear/host.log', text)
        # A second pass while that thread is open files nothing.
        again, covered = threads.plan(results, RUN, 'c0ffee' * 7, open_ + [('m-new', text)])
        self.assertEqual(again, [])
        self.assertEqual(len(covered), 3)

    def test_a_step_failing_across_a_host_is_one_thread(self):
        plugins = [f'p{i}' for i in range(threads.WIDE)]
        results = [cell(p, host='bloom', fmt=f, failing='editor')
                   for p in plugins for f in ('clap', 'vst3')] + [cell('smear')]
        posts, _ = threads.plan(results, RUN, 'abc', [])
        self.assertEqual([k for k, _ in posts], [('bloom', 'linux', 'editor', None),
                                                 ('reaper', 'linux', 'bounce', 'smear')])
        self.assertIn(f'**{threads.WIDE} plugins fail `editor` in Bloom on Linux**', posts[0][1])
        self.assertEqual(posts[0][1].count('- compat/results/bloom/'), 2 * threads.WIDE)

    def test_never_more_than_max_threads_a_run(self):
        steps = ('scan', 'instantiate', 'editor', 'automate', 'state', 'bounce', 'unload')
        results = [cell(f'p{i}', failing=s) for i, s in enumerate(steps)]
        results += [cell('q', os_='macos')]
        posts, _ = threads.plan(results, RUN, 'abc', [])
        self.assertEqual(len(posts), threads.MAX_THREADS)
        last = posts[-1][1]
        left = len(results) - (threads.MAX_THREADS - 1)
        self.assertIn(f'**{left} more failures**', last)
        self.assertEqual(last.count('Host pass failure: '), left)


if __name__ == '__main__':
    unittest.main()
