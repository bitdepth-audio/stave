"""The work worker declares the coding gateway it must reach."""
from pathlib import Path
import unittest

from test_work_egress import declared_hosts

ROOT = Path(__file__).resolve().parents[2]
WORK = ROOT / 'ci' / 'work.yaml'


class WorkGatewayEgress(unittest.TestCase):
    def test_worker_declares_coding_gateway(self):
        self.assertIn('ab.chatgpt.com', declared_hosts(WORK.read_text()))


if __name__ == '__main__':
    unittest.main()
