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
                        self.assertIn("crates/example/Cargo.toml", errors[0])
