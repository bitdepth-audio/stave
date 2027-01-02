"""Print the machine image.verify should boot-test ctrl:image/stave-ci on.

Reads `ctrl list --kind machine -o json` on stdin: of the online linux/amd64
machines that run containers (the gates place on any of them), the least
busy. Exits 1 when none is.
"""
import json
import sys


def capable(machine):
    facts = machine['meta'].get('facts', {})
    return (facts.get('fact.ctrl/online') == 'true'
            and facts.get('fact.ctrl/platform') == 'linux/amd64'
            and 'container' in facts.get('fact.ctrl/instance-kinds', []))


def busy(machine):
    return float(machine['meta']['facts'].get('fact.ctrl/cpu-utilization', 1))


machines = sorted(filter(capable, json.load(sys.stdin)), key=lambda m: (busy(m), m['meta']['ref']))
if not machines:
    sys.exit('ci/image/verify_machine.py: no online linux/amd64 container machine')
print(machines[0]['meta']['ref'])
