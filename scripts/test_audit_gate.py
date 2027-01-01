#!/usr/bin/env python3
"""Regression tests for scripts/audit-gate.py (run: python3 -m unittest)."""

from __future__ import annotations

import importlib.util
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location(
    "audit_gate", Path(__file__).with_name("audit-gate.py")
)
audit_gate = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(audit_gate)


def entry(name="crate", version="1.0.0", advisory_id="RUSTSEC-0000-0000"):
    advisory = None if advisory_id is None else {"id": advisory_id}
    return {"package": {"name": name, "version": version}, "advisory": advisory}


class AuditGateTest(unittest.TestCase):
    def test_clean_report_passes(self):
        failures, soft = audit_gate.evaluate(
            {"vulnerabilities": {"count": 0, "list": []}, "warnings": {}}
        )
        self.assertEqual(failures, [])
        self.assertEqual(soft, [])

    def test_vulnerability_fails(self):
        failures, _ = audit_gate.evaluate(
            {"vulnerabilities": {"count": 1, "list": [entry()]}, "warnings": {}}
        )
        self.assertEqual(len(failures), 1)

    def test_yanked_with_null_advisory_fails_without_crashing(self):
        failures, _ = audit_gate.evaluate(
            {
                "vulnerabilities": {"count": 0, "list": []},
                "warnings": {"yanked": [entry(advisory_id=None)]},
            }
        )
        self.assertEqual(len(failures), 1)
        self.assertIn("yanked", failures[0])

    def test_unsound_fails(self):
        failures, _ = audit_gate.evaluate(
            {
                "vulnerabilities": {"count": 0, "list": []},
                "warnings": {"unsound": [entry()]},
            }
        )
        self.assertEqual(len(failures), 1)

    def test_unmaintained_is_warning_only(self):
        failures, soft = audit_gate.evaluate(
            {
                "vulnerabilities": {"count": 0, "list": []},
                "warnings": {"unmaintained": [entry()]},
            }
        )
        self.assertEqual(failures, [])
        self.assertEqual(len(soft), 1)


if __name__ == "__main__":
    unittest.main()
