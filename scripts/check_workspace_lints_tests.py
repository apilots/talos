import tempfile
import unittest
from pathlib import Path

from check_error_contract import workspace_lint_errors


class WorkspaceLintTests(unittest.TestCase):
    def test_cargo_members_must_opt_in_to_workspace_lints(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            member = root / "crates" / "example"
            member.mkdir(parents=True)
            package = (
                '[package]\nname = "example"\nversion = "0.1.0"\nedition = "2021"\n'
            )
            examples = [
                ("", False),
                ("[lints", False),
                ("lints = []", False),
                ("[lints.rust]\nunsafe_code = 'deny'", False),
                ("[lints]\nworkspace = true", True),
                ("[lints]\n# Inherit defaults.\nworkspace = true", True),
            ]
            for lints, valid in examples:
                with self.subTest(lints=lints):
                    (member / "Cargo.toml").write_text(package + lints)
                    errors = workspace_lint_errors(root)
                    self.assertEqual(not errors, valid, errors)
                    if not valid:
                        self.assertTrue(errors[0].startswith("crates/example/Cargo.toml: "), errors)


    def test_diagnostics_can_use_the_repository_root(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            member = root / "talos-rs/crates/example"
            member.mkdir(parents=True)
            manifest = member / "Cargo.toml"
            for content in ("[lints", "[lints]\nworkspace = false\n"):
                with self.subTest(content=content):
                    manifest.write_text(content)
                    errors = workspace_lint_errors(member, base=root)
                    self.assertEqual(len(errors), 1)
                    self.assertTrue(
                        errors[0].startswith("talos-rs/crates/example/Cargo.toml: "),
                        errors,
                    )
