#!/usr/bin/env python3
"""Tests for scripts/check_ignored_tests.py."""

from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "check_ignored_tests.py"
ISSUE = "https://github.com/apilots/talos/issues/1"


def run_check(*args: str, cwd: Path | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args],
        cwd=cwd,
        text=True,
        capture_output=True,
        check=False,
    )


def write(root: Path, relative: str, content: str) -> None:
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content)


class CheckIgnoredTestsTests(unittest.TestCase):
    def test_accepts_issue_url_in_ignore_reason(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(
                root,
                "src/lib.rs",
                '#[test]\n'
                f'#[ignore = "{ISSUE} requires docker"]\n'
                "fn env_gated() {}\n",
            )
            result = run_check("--root", str(root))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("1 Rust #[ignore], 0 frontend skip(s)", result.stdout)

    def test_rejects_bare_ignore_and_reason_without_issue(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root, "a.rs", "#[test]\n#[ignore]\nfn bare() {}\n")
            write(
                root,
                "b.rs",
                '#[test]\n#[ignore = "requires docker"]\nfn reason_only() {}\n',
            )
            result = run_check("--root", str(root))
            self.assertEqual(result.returncode, 1)
            self.assertIn("a.rs:2:", result.stderr)
            self.assertIn("b.rs:2:", result.stderr)
            self.assertIn("2 missing issue link(s)", result.stderr)
            self.assertNotIn("https://github.com/apilots/talos/issues/", result.stderr.split("b.rs:2:")[1].splitlines()[1])

    def test_accepts_multiline_and_cfg_attr_ignore(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(
                root,
                "multi.rs",
                "#[test]\n"
                "#[ignore = \n"
                f'    "{ISSUE} wrapped reason"\n'
                "]\n"
                "fn wrapped() {}\n\n"
                "#[test]\n"
                f'#[cfg_attr(target_os = "windows", ignore = "{ISSUE} windows only")]\n'
                "fn windows_only() {}\n",
            )
            result = run_check("--root", str(root))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("2 Rust #[ignore]", result.stdout)

    def test_cfg_attr_without_url_fails_feature_named_ignore_is_not_an_ignore(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(
                root,
                "cfg.rs",
                '#[cfg_attr(windows, ignore)]\nfn missing_url() {}\n'
                '#[cfg_attr(feature = "ignore", test)]\nfn not_an_ignore() {}\n',
            )
            result = run_check("--root", str(root))
            self.assertEqual(result.returncode, 1, result.stdout)
            self.assertIn("cfg.rs:1:", result.stderr)
            self.assertNotIn("cfg.rs:3:", result.stderr)
            self.assertIn("1 missing issue link(s)", result.stderr)

    def test_ignores_in_comments_and_strings_are_not_checked(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(
                root,
                "comments.rs",
                '// #[ignore]\n'
                "/*\n#[ignore]\n*/\n"
                'const MSG: &str = "#[ignore = \\"nope\\"]";\n'
                "fn ok() {}\n",
            )
            result = run_check("--root", str(root))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("0 Rust #[ignore], 0 frontend skip(s)", result.stdout)

    def test_skips_target_and_node_modules(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root, "target/debug/foo.rs", "#[ignore]\nfn hidden() {}\n")
            write(root, "web/node_modules/pkg/index.ts", "it.skip('hidden', () => {})\n")
            result = run_check("--root", str(root))
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_frontend_skip_requires_nearby_issue_url(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root, "bad.test.ts", "it.skip('flaky in CI', () => {})\n")
            write(
                root,
                "good.test.ts",
                f"// {ISSUE}: flaky in CI\n"
                "it.skip('flaky in CI', () => {})\n"
                f"test.skip('{ISSUE} also in the name', () => {{}})\n",
            )
            write(
                root,
                "conditional.test.ts",
                "const describeIntegration = runIntegration ? describe : describe.skip;\n"
                "it.skipIf(process.platform !== 'linux')('platform', () => {})\n",
            )
            result = run_check("--root", str(root))
            self.assertEqual(result.returncode, 1)
            self.assertIn("bad.test.ts:1:", result.stderr)
            self.assertNotIn("good.test.ts:", result.stderr)
            self.assertNotIn("conditional.test.ts:", result.stderr)
            self.assertIn("1 missing issue link(s)", result.stderr)

    def test_frontend_skip_in_comment_is_not_checked(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root, "note.ts", "// it.skip('not a real skip', () => {})\n")
            result = run_check("--root", str(root))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("0 frontend skip(s)", result.stdout)

    def test_missing_root_exits_2(self) -> None:
        result = run_check("--root", "/tmp/check-ignored-tests-does-not-exist")
        self.assertEqual(result.returncode, 2)
        self.assertIn("not a directory", result.stderr)


if __name__ == "__main__":
    unittest.main()
