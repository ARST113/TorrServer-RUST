#!/usr/bin/env python3
"""Nightly perf gate: compare this run's benchmark numbers with the committed
baseline (.github/perf-baseline) and fail on a large regression.

    perf-gate.py [--max-ratio 1.5] BASELINE CURRENT HISTORY

BASELINE and CURRENT hold `metric<TAB>value` lines; # starts a comment. The
benchmarks write CURRENT when SEEDPIPE_BENCH_OUT names the file (`sched` fill
benchmark, loopback throughput, cache-hit TTFB). Every value is a cost: larger
is worse. A metric seen twice in CURRENT keeps its smallest value.

The metrics in BASELINE are the gated ones; the others are only recorded. A
gated metric missing from CURRENT fails (a benchmark stopped reporting), and so
does a BASELINE that is missing, empty or malformed: this script never adopts a
run as the baseline. Each CURRENT value is appended to HISTORY as
`unix_time<TAB>commit<TAB>metric<TAB>value`, whatever the verdict.
"""

import argparse
import os
import sys
import time


def read(path):
    """The metrics in `path`; raises ValueError on a malformed line."""
    values = {}
    with open(path, encoding="utf-8") as f:
        for number, line in enumerate(f, 1):
            line = line.rstrip("\n")
            if not line.strip() or line.startswith("#"):
                continue
            metric, _, text = line.partition("\t")
            if not metric or not text.isascii() or not text.isdigit() or int(text) == 0:
                raise ValueError(f"{path}:{number}: not a `metric<TAB>value` line: {line!r}")
            value = int(text)
            values[metric] = min(value, values.get(metric, value))
    if not values:
        raise ValueError(f"{path}: no metrics")
    return values


def main():
    parser = argparse.ArgumentParser(description="Compare benchmark numbers with the baseline.")
    parser.add_argument("--max-ratio", type=float, default=1.5)
    parser.add_argument("baseline")
    parser.add_argument("current")
    parser.add_argument("history")
    args = parser.parse_args()

    try:
        current = read(args.current)
        now = int(time.time())
        commit = os.environ.get("GITHUB_SHA", "local")
        with open(args.history, "a", encoding="utf-8") as history:
            for metric, value in sorted(current.items()):
                history.write(f"{now}\t{commit}\t{metric}\t{value}\n")
        baseline = read(args.baseline)
    except (OSError, ValueError) as error:
        print(f"::error::perf-gate: {error}")
        return 2

    failed = []
    print(f"{'metric':40} {'baseline':>14} {'current':>14} {'ratio':>7}")
    for metric in sorted(baseline.keys() | current.keys()):
        base, value = baseline.get(metric), current.get(metric)
        if base is None:
            print(f"{metric:40} {'-':>14} {value:>14} {'-':>7}  (not gated)")
            continue
        if value is None:
            failed.append(f"{metric} was not measured")
            print(f"{metric:40} {base:>14} {'missing':>14} {'-':>7}  MISSING")
            continue
        ratio = value / base
        mark = ""
        if ratio > args.max_ratio:
            failed.append(f"{metric} is {ratio:.2f}x its baseline")
            mark = "  REGRESSION"
        elif ratio * args.max_ratio < 1:
            mark = "  (much faster: lower its baseline)"
        print(f"{metric:40} {base:>14} {value:>14} {ratio:7.2f}{mark}")
    if failed:
        print(
            f"::error::perf-gate: {'; '.join(failed)} (limit {args.max_ratio}x). "
            f"Fix it, or change {args.baseline} and say why."
        )
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
