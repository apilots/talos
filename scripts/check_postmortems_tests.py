from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

from check_postmortems import (
    inspect_postmortems,
    match_glob,
    match_postmortems,
    next_postmortem_id,
)


VALID_ENTRY = """---
date: 2026-12-15
paths:
  - talos-rs/Cargo.toml
  - .github/workflows/release*.yml
---

# Release version preparation

## Symptom

Release branch diverged from main.

## Root Cause

Version bump landed only on the release branch.

## Bad vs. Good Pattern

Bad: bump on branch. Good: bump on main first.

## Automated Guard

Checked by scripts/check-release-version.sh.
"""


class PostmortemTests(unittest.TestCase):
    def setUp(self):
        fixture = tempfile.TemporaryDirectory()
        self.addCleanup(fixture.cleanup)
        self.root = Path(fixture.name)
        (self.root / "README.md").write_text("# Postmortems\n", encoding="utf-8")

    def write_entry(self, name: str, content: str = VALID_ENTRY) -> None:
        (self.root / name).write_text(content, encoding="utf-8")

    def test_validates_numbered_entries_and_computes_next_id(self):
        self.write_entry("001-release-version.md")
        self.write_entry(
            "002-dev-migrations.md",
            VALID_ENTRY.replace("talos-rs/Cargo.toml", "talos-rs/crates/store/**"),
        )
        entries, errors = inspect_postmortems(self.root)
        self.assertEqual(errors, [])
        self.assertEqual([entry.id for entry in entries], ["001", "002"])
        self.assertEqual(next_postmortem_id(entries), "003")

    def test_rejects_missing_readme(self):
        (self.root / "README.md").unlink()
        self.write_entry("001-release-version.md")
        _, errors = inspect_postmortems(self.root)
        self.assertIn("Missing docs/postmortem/README.md", errors)

    def test_rejects_invalid_filenames_and_zero_id(self):
        self.write_entry("000-zero-id.md")
        self.write_entry("1-short-id.md")
        self.write_entry("002-Upper_Case.md")
        _, errors = inspect_postmortems(self.root)
        self.assertEqual(len(errors), 3)

    def test_rejects_duplicate_ids(self):
        self.write_entry("001-first-issue.md")
        self.write_entry("001-second-issue.md")
        _, errors = inspect_postmortems(self.root)
        self.assertTrue(any("Duplicate postmortem ID 001" in err for err in errors))

    def test_rejects_missing_or_empty_required_sections(self):
        broken = VALID_ENTRY.replace("## Root Cause\n\nVersion bump landed only on the release branch.\n\n", "")
        self.write_entry("001-missing-section.md", broken)
        _, errors = inspect_postmortems(self.root)
        self.assertIn(
            "001-missing-section.md: missing required section '## Root Cause'",
            errors,
        )

        empty_guard = VALID_ENTRY.replace(
            "Checked by scripts/check-release-version.sh.", ""
        )
        self.write_entry("002-empty-section.md", empty_guard)
        _, errors = inspect_postmortems(self.root)
        self.assertIn(
            "002-empty-section.md: empty required section '## Automated Guard'",
            errors,
        )

    def test_ignores_headings_inside_fenced_code_blocks(self):
        tricky = VALID_ENTRY.replace(
            "## Automated Guard\n\nChecked by scripts/check-release-version.sh.",
            "```markdown\n## Automated Guard\n\nNot a real section.\n```",
        )
        self.write_entry("001-fenced-heading.md", tricky)
        _, errors = inspect_postmortems(self.root)
        self.assertIn(
            "001-fenced-heading.md: missing required section '## Automated Guard'",
            errors,
        )

    def test_rejects_missing_or_invalid_paths_frontmatter(self):
        no_paths = VALID_ENTRY.replace(
            "paths:\n  - talos-rs/Cargo.toml\n  - .github/workflows/release*.yml\n",
            "",
        )
        self.write_entry("001-no-paths.md", no_paths)
        _, errors = inspect_postmortems(self.root)
        self.assertTrue(any("non-empty 'paths' list" in err for err in errors))

        abs_path = VALID_ENTRY.replace("talos-rs/Cargo.toml", "/etc/passwd")
        self.write_entry("002-abs-path.md", abs_path)
        _, errors = inspect_postmortems(self.root)
        self.assertTrue(any("must be repo-relative" in err for err in errors))

    def test_supports_inline_paths_list(self):
        inline = VALID_ENTRY.replace(
            "paths:\n  - talos-rs/Cargo.toml\n  - .github/workflows/release*.yml",
            "paths: [talos-rs/Cargo.toml, justfile]",
        )
        self.write_entry("001-inline-paths.md", inline)
        entries, errors = inspect_postmortems(self.root)
        self.assertEqual(errors, [])
        self.assertEqual(entries[0].patterns, ("talos-rs/Cargo.toml", "justfile"))

    def test_glob_matching_handles_single_and_double_wildcards(self):
        self.assertTrue(match_glob("talos-rs/Cargo.toml", "talos-rs/Cargo.toml"))
        self.assertTrue(
            match_glob(".github/workflows/release-preflight.yml", ".github/workflows/release*.yml")
        )
        self.assertFalse(
            match_glob(".github/workflows/sub/release.yml", ".github/workflows/release*.yml")
        )
        self.assertTrue(
            match_glob("talos-rs/crates/orchestration/store/src/lib.rs", "talos-rs/crates/orchestration/store/**")
        )
        self.assertTrue(
            match_glob("a/b.rs", "a/**/b.rs")
        )
        self.assertTrue(
            match_glob("a/x/y/b.rs", "a/**/b.rs")
        )
        self.assertFalse(
            match_glob("other/crates/store/src/lib.rs", "talos-rs/crates/orchestration/store/**")
        )

    def test_match_postmortems_returns_matching_entries_and_paths(self):
        self.write_entry("001-release-version.md")
        self.write_entry(
            "002-dev-migrations.md",
            VALID_ENTRY.replace(
                "  - talos-rs/Cargo.toml\n  - .github/workflows/release*.yml",
                "  - talos-rs/crates/orchestration/store/**\n  - justfile",
            ).replace("# Release version preparation", "# Isolate dev migrations"),
        )
        entries, errors = inspect_postmortems(self.root)
        self.assertEqual(errors, [])

        matched = match_postmortems(
            entries,
            [
                "talos-rs/Cargo.toml",
                "talos-rs/crates/orchestration/store/migrations/001.sql",
                "README.md",
            ],
        )
        self.assertEqual(len(matched), 2)
        self.assertEqual(matched[0][0].id, "001")
        self.assertEqual(matched[0][1], ["talos-rs/Cargo.toml"])
        self.assertEqual(matched[1][0].id, "002")
        self.assertEqual(
            matched[1][1], ["talos-rs/crates/orchestration/store/migrations/001.sql"]
        )


if __name__ == "__main__":
    unittest.main()
