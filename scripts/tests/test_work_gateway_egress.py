"""The work worker declares the coding gateway it must reach."""
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
WORK = ROOT / 'ci' / 'work.yaml'


class WorkGatewayEgress(unittest.TestCase):
    def test_worker_declares_coding_gateway(self):
        text = WORK.read_text()
        worker = text.split('\ninstances:\n', 1)[1].split('\nsteps:\n', 1)[0]
        self.assertIn('egress: {declared: {hosts: [ab.chatgpt.com]}}', worker)


if __name__ == '__main__':
    unittest.main()
