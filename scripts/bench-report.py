#!/usr/bin/env python3
"""The pipeline benchmark's report (ADR-0053): the median and p95 of one run of each case.

Reads criterion's samples under target/criterion/<group>/<case>/new/sample.json (each sample is
`iters` runs taking `times` nanoseconds in all), and prints a Markdown table, which it also
writes to target/bench-report.md. Run from the repository root after
`cargo bench -p nolos-driver --bench pipeline`.
"""

import json
import pathlib
import sys

ROOT = pathlib.Path("target/criterion")
GROUPS = ["check", "build"]
CASES = ["p2p", "cash_out", "merchant_pay", "payroll", "remittance", "examples", "synthetic"]


def per_run_ms(path: pathlib.Path) -> list[float]:
    data = json.loads(path.read_text())
    return sorted(t / i / 1e6 for i, t in zip(data["iters"], data["times"]))


def quantile(xs: list[float], q: float) -> float:
    """The `q` quantile by linear interpolation between closest ranks."""
    k = (len(xs) - 1) * q
    lo, hi = int(k), min(int(k) + 1, len(xs) - 1)
    return xs[lo] + (xs[hi] - xs[lo]) * (k - lo)


def main() -> int:
    lines = [
        "| case | check median (ms) | check p95 (ms) | build median (ms) | build p95 (ms) |",
        "|---|---|---|---|---|",
    ]
    missing = []
    for case in CASES:
        cells = [case]
        for group in GROUPS:
            sample = ROOT / group / case / "new" / "sample.json"
            if not sample.exists():
                missing.append(f"{group}/{case}")
                cells += ["—", "—"]
                continue
            xs = per_run_ms(sample)
            cells += [f"{quantile(xs, 0.5):.2f}", f"{quantile(xs, 0.95):.2f}"]
        lines.append("| " + " | ".join(cells) + " |")
    text = "\n".join(lines) + "\n"
    print(text)
    pathlib.Path("target/bench-report.md").write_text(text)
    if missing:
        print("missing samples: " + ", ".join(missing), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
