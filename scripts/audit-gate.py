#!/usr/bin/env python3
"""Hard floor for cargo-audit JSON reports.

Fails on vulnerabilities, unsound advisories and yanked packages.
Unmaintained advisories are reported as warnings only: they are tracked
in issue #10 and must not silently block unrelated work, but they are
never hidden either.

cargo-audit emits ``advisory: null`` for yanked warnings; every access
below tolerates that instead of crashing (the original inline gate in
security.yml died on exactly this shape).
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

HARD_WARNING_KINDS = {"unsound", "yanked"}


def describe(kind: str, entry: dict) -> str:
    package = entry.get("package") or {}
    advisory = entry.get("advisory") or {}
    advisory_id = advisory.get("id") or "no advisory (yanked)"
    return (
        f"{kind}: {package.get('name', '?')} {package.get('version', '?')} "
        f"({advisory_id})"
    )


def evaluate(report: dict) -> tuple[list[str], list[str]]:
    """Return (hard_failures, soft_warnings) for one audit report."""
    failures: list[str] = []
    soft: list[str] = []

    vulnerabilities = report.get("vulnerabilities") or {}
    for item in vulnerabilities.get("list") or []:
        failures.append(describe("vulnerability", item))
    count = int(vulnerabilities.get("count") or 0)
    if count and not vulnerabilities.get("list"):
        failures.append(f"vulnerability: {count} reported without details")

    warnings = report.get("warnings") or {}
    for kind, entries in warnings.items():
        for entry in entries or []:
            line = describe(kind, entry)
            if kind in HARD_WARNING_KINDS:
                failures.append(line)
            else:
                soft.append(line)
    return failures, soft


def main(argv: list[str]) -> int:
    if len(argv) < 2:
        print("usage: audit-gate.py REPORT.json [REPORT.json ...]", file=sys.stderr)
        return 2

    exit_code = 0
    for name in argv[1:]:
        path = Path(name)
        if not path.is_file() or path.stat().st_size == 0:
            print(f"{name}: cargo-audit did not produce a report", file=sys.stderr)
            exit_code = 1
            continue
        try:
            report = json.loads(path.read_text(encoding="utf-8"))
        except json.JSONDecodeError as error:
            print(f"{name}: invalid audit JSON: {error}", file=sys.stderr)
            exit_code = 1
            continue
        failures, soft = evaluate(report)
        for line in soft:
            print(f"{name}: warning: {line}")
        for line in failures:
            print(f"{name}: FAIL: {line}", file=sys.stderr)
        if failures:
            exit_code = 1
        else:
            print(f"{name}: audit gate passed ({len(soft)} informational warnings)")
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
