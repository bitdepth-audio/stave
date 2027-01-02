"""The verdict of ci/face-budget.sh (m-96fb69dd) from its runs' figures.

Input: one line per run, `<label> <best ms> <median ms>`, labels main-0,
main-1 (main's even and odd rounds), candidate and injected-regression.
A side's figure is the median of its runs' best CPU frames. Three ratio
checks against one budget: main against itself, the candidate against
main, and the injected regression against the candidate (which must
exceed it). Prints every run and each ratio; exits non-zero naming the
first check that failed.
"""
import statistics
import sys


def parse(lines):
    runs = {}
    for line in lines:
        label, best, median = line.split()
        runs.setdefault(label, []).append((float(best), float(median)))
    return runs


def checks(runs, budget):
    def figure(*labels):
        return statistics.median(best for label in labels for best, _ in runs[label])

    main_a, main_b = figure('main-0'), figure('main-1')
    main, candidate = figure('main-0', 'main-1'), figure('candidate')
    regressed = figure('injected-regression')
    hi, lo = max(main_a, main_b), min(main_a, main_b)
    return [
        ('main/main', hi, lo, hi / lo <= budget),
        ('candidate/main', candidate, main, candidate / main <= budget),
        ('injected-regression/candidate', regressed, candidate, regressed / candidate > budget),
    ]


FAILURES = {
    'main/main': 'main against itself moved more than the budget; this instance cannot resolve it',
    'candidate/main': "the candidate's frame costs more than the budget relative to main",
    'injected-regression/candidate':
        'an injected extra live-spectrum update stayed within the budget; '
        'the comparison cannot see a regression',
}


def main(path, budget):
    runs = parse(open(path, encoding='utf-8'))
    for label, samples in runs.items():
        print(f'FRAME_BUDGET {label} runs (best, median ms CPU): {samples}')
    results = checks(runs, budget)
    for name, top, bottom, ok in results:
        print(f"FRAME_BUDGET {name}: {top:.2f} / {bottom:.2f} ms = {top / bottom:.3f} "
              f"(budget {budget:.2f}) {'ok' if ok else 'FAILED'}")
    for name, _, _, ok in results:
        if not ok:
            return f'face-budget: {FAILURES[name]}'
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1], float(sys.argv[2])))
