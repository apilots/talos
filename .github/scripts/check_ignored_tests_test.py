"""Run ignored-test issue checks as part of the repository policy job.

The policy workflow already discovers `*_test.py` under `.github/scripts`.
This module is the wiring for `scripts/check_ignored_tests.py`: it runs the
script's unit tests and then the repository-wide gate.
"""

from __future__ import annotations

from pathlib import Path
import subprocess
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS = ROOT / "scripts"


def run_script(relative: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(SCRIPTS / relative)],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    )


class IgnoredTestPolicyTests(unittest.TestCase):
    def test_check_ignored_tests_unit_tests(self) -> None:
        result = run_script("check_ignored_tests_tests.py")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_repository_ignored_tests_link_issues(self) -> None:
        result = run_script("check_ignored_tests.py")
        self.assertEqual(
            result.returncode,
            0,
            result.stdout + result.stderr,
        )
        self.assertIn("Ignored-test issue check passed:", result.stdout)


if __name__ == "__main__":
    unittest.main()
