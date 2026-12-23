import importlib.util
import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('report', ROOT / 'ci' / 'report.py')
report = importlib.util.module_from_spec(spec)
spec.loader.exec_module(report)


class TrafficLines(unittest.TestCase):
    def test_the_trust_pages_views_are_their_own_line(self):
        pages = [{'name': '/', 'pageViews': 40}, {'name': '/trust/', 'pageViews': 7},
                 {'name': '/roadmap/', 'pageViews': 2}, {'name': '/trust/extra/', 'pageViews': 5},
                 {'name': '/go/bloom/', 'pageViews': 3}]
        traffic = {'days': [{'date': '2026-12-22', 'visits': 30, 'pageViews': 57}],
                   'pages': pages, 'referrers': [], 'pulledAt': '2026-12-23T00:10:00Z'}
        report.api = lambda path, **query: traffic
        lines = report.traffic_lines('2026-12-22')
        self.assertIn('- Trust pages: /trust/ 7, /changelog/ 0, /roadmap/ 2', lines)
        self.assertIn('- Buy clicks (/go/<product>/): bloom 3 (total 3)', lines)


if __name__ == '__main__':
    unittest.main()
