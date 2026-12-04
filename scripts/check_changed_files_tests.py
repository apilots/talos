import unittest

from check_changed_files import (
    frontend_line_limit,
    line_limit_error,
    parse_name_status,
    rust_line_limit,
    validate_json,
    task_artifact,
)


class ChangedFilePolicyTests(unittest.TestCase):
    def test_frontend_limits_match_file_roles(self):
        self.assertEqual(
            frontend_line_limit("talos-app/web/src/features/chat/components/Card.tsx"),
            (200, "frontend component"),
        )
        self.assertEqual(
            frontend_line_limit("talos-app/web/src/pages/Home.tsx"),
            (300, "frontend page"),
        )
        self.assertEqual(
            frontend_line_limit("talos-app/web/src/pages/Home.test.tsx"),
            (300, "frontend test"),
        )

    def test_rust_limits_separate_source_and_tests(self):
        self.assertEqual(
            rust_line_limit("talos-rs/crates/example/src/lib.rs"),
            (800, "Rust source"),
        )
        self.assertEqual(
            rust_line_limit("talos-rs/crates/example/src/lib_tests.rs"),
            (1200, "Rust test"),
        )

    def test_new_file_must_respect_limit(self):
        self.assertIsNotNone(
            line_limit_error("new.rs", "Rust source", 800, None, 801)
        )

    def test_historical_over_limit_file_may_not_grow(self):
        self.assertIsNone(
            line_limit_error("old.rs", "Rust source", 800, 1000, 999)
        )
        self.assertIsNotNone(
            line_limit_error("old.rs", "Rust source", 800, 1000, 1001)
        )

    def test_local_evidence_and_task_plans_are_excluded_from_commits(self):
        for path in (
            "output/checks.log",
            ".tmp/scratch.zip",
            "talos-e2e/.tmp/result.json",
            ".tmp-ui-review",
            ".tmp-ui-review/screenshot.png",
            "spec/feat-001/IMPLEMENTATION_PLAN.md",
            "spec/feat-001/feature-IMPLEMENTATION_PLAN.md",
        ):
            with self.subTest(path=path):
                self.assertTrue(task_artifact(path))

    def test_reusable_procedures_and_source_directories_remain_trackable(self):
        for path in (
            "spec/feat-001/verification.md",
            "src/output/codec.rs",
            "scripts/.tmp-ui-review.mjs",
            "talos-e2e/.tmp-durable/procedure.md",
        ):
            with self.subTest(path=path):
                self.assertFalse(task_artifact(path))

    def test_invalid_json_is_rejected(self):
        self.assertIsNotNone(validate_json("config.json", b"{"))
        self.assertIsNone(validate_json("config.json", b'{"ok": true}'))

    def test_json_rejects_duplicate_names_before_objects_are_constructed(self):
        for value in (b'{"x": 0, "x": 1}', br'[{"inner": {"x": 1, "\u0078": 2}}]'):
            with self.subTest(value=value):
                self.assertIn("example.json", validate_json("example.json", value) or "")

    def test_json_rejects_nonstandard_constants_at_any_depth(self):
        for token in (b"NaN", b"Infinity", b"-Infinity"):
            with self.subTest(token=token):
                self.assertIn("example.json", validate_json("example.json", b"[" + token + b"]") or "")

    def test_json_accepts_distinct_objects_and_quoted_constants(self):
        self.assertIsNone(validate_json("valid.json", b'[{"x":"NaN"},{"x":"Infinity"}]'))

    def test_json_preserves_valid_number_syntax_and_other_file_types(self):
        self.assertIsNone(validate_json("valid.json", b"1e9999"))
        self.assertIsNone(validate_json("example.bin", b"\xff"))

    def test_json_preserves_supported_utf16_and_utf32_inputs(self):
        for encoding in ("utf-16", "utf-32"):
            with self.subTest(encoding=encoding):
                self.assertIsNone(validate_json("valid.json", '{"x": 1}'.encode(encoding)))

    def test_rename_keeps_the_original_baseline_path(self):
        changes = parse_name_status(b"R100\0old.ts\0new.ts\0M\0same.rs\0A\0new.rs\0")

        self.assertEqual(
            [(change.path, change.base_path) for change in changes],
            [("new.rs", None), ("new.ts", "old.ts"), ("same.rs", "same.rs")],
        )


if __name__ == "__main__":
    unittest.main()
