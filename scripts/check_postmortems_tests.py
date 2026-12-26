import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from check_postmortems import (
    PostmortemBaseline,
    changed_files_in_git,
    compile_glob,
    inspect_postmortems,
    match_postmortems,
    next_postmortem_id,
    read_baseline,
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


def _git(cwd: Path, *args: str) -> str:
    return subprocess.check_output(
        ["git", *args], cwd=cwd, text=True, stderr=subprocess.STDOUT
    ).strip()


def _init_git_repo(root: Path) -> None:
    _git(root, "init")
    _git(root, "config", "user.email", "test@example.com")
    _git(root, "config", "user.name", "Test User")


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
        broken = VALID_ENTRY.replace(
            "## Root Cause\n\nVersion bump landed only on the release branch.\n\n", ""
        )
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

    def test_rejects_unsupported_frontmatter_paths_syntax(self):
        inline_list = VALID_ENTRY.replace(
            "paths:\n  - talos-rs/Cargo.toml\n  - .github/workflows/release*.yml",
            'paths: ["docs/a,b.md"]',
        )
        self.write_entry("001-inline-list.md", inline_list)

        inline_comment = VALID_ENTRY.replace(
            "  - talos-rs/Cargo.toml",
            "  - justfile # dev-server",
        )
        self.write_entry("002-inline-comment.md", inline_comment)

        quoted_trailing = VALID_ENTRY.replace(
            "  - talos-rs/Cargo.toml",
            '  - "justfile" # dev-server',
        )
        self.write_entry("003-quoted-comment.md", quoted_trailing)

        _, errors = inspect_postmortems(self.root)
        self.assertTrue(
            any(
                "001-inline-list.md: frontmatter line 3: 'paths' must use a YAML block list"
                in err
                for err in errors
            )
        )
        self.assertTrue(
            any(
                "002-inline-comment.md: frontmatter line 4: inline comments are not supported"
                in err
                for err in errors
            )
        )
        self.assertTrue(
            any(
                "003-quoted-comment.md: frontmatter line 4: malformed quoted value or trailing content"
                in err
                for err in errors
            )
        )

    def test_quoted_block_list_path_matches_end_to_end(self):
        quoted = VALID_ENTRY.replace(
            "  - talos-rs/Cargo.toml\n  - .github/workflows/release*.yml",
            '  - "docs/a,b.md"\n  - "docs/with space.md"',
        )
        self.write_entry("001-quoted-paths.md", quoted)
        entries, errors = inspect_postmortems(self.root)
        self.assertEqual(errors, [])

        matched = match_postmortems(
            entries, ["docs/a,b.md", "docs/with space.md", "docs/a"]
        )
        self.assertEqual(len(matched), 1)
        self.assertEqual(matched[0][1], ["docs/a,b.md", "docs/with space.md"])

    def test_rejects_duplicate_paths_block(self):
        dup = VALID_ENTRY.replace(
            "  - .github/workflows/release*.yml",
            "  - .github/workflows/release*.yml\npaths:\n  - scripts/**",
        )
        self.write_entry("001-dup-paths.md", dup)
        _, errors = inspect_postmortems(self.root)
        self.assertTrue(
            any(
                "001-dup-paths.md: frontmatter line 6: duplicate 'paths' block" in err
                for err in errors
            )
        )

    def test_leading_dot_slash_pattern_normalizes_and_rejects_invalid_forms(self):
        dot_slash = VALID_ENTRY.replace(
            "  - talos-rs/Cargo.toml\n  - .github/workflows/release*.yml",
            "  - ./justfile\n  - ./talos-rs/crates/orchestration/store/**",
        )
        self.write_entry("001-dot-slash.md", dot_slash)
        entries, errors = inspect_postmortems(self.root)
        self.assertEqual(errors, [])

        matched = match_postmortems(
            entries,
            [
                "justfile",
                "talos-rs/crates/orchestration/store/src/lib.rs",
                "README.md",
            ],
        )
        self.assertEqual(len(matched), 1)
        self.assertEqual(
            matched[0][1],
            ["justfile", "talos-rs/crates/orchestration/store/src/lib.rs"],
        )

        bad_empty = VALID_ENTRY.replace("talos-rs/Cargo.toml", "./")
        self.write_entry("002-empty-dot-slash.md", bad_empty)
        bad_escape = VALID_ENTRY.replace("talos-rs/Cargo.toml", "./../secret.txt")
        self.write_entry("003-escape-dot-slash.md", bad_escape)
        _, errors = inspect_postmortems(self.root)
        self.assertTrue(
            any("002-empty-dot-slash.md: empty path pattern" in err for err in errors)
        )
        self.assertTrue(
            any(
                "003-escape-dot-slash.md: path pattern cannot traverse parent directories"
                in err
                for err in errors
            )
        )

    def test_invalid_glob_rejected_identically_in_validation_and_matching(self):
        invalid_pattern = "scripts/[z-a].py"
        bad_doc = VALID_ENTRY.replace("talos-rs/Cargo.toml", invalid_pattern)
        self.write_entry("001-bad-glob.md", bad_doc)

        _, errors = inspect_postmortems(self.root)
        self.assertTrue(
            any("unsupported character-class syntax" in err for err in errors)
        )
        with self.assertRaisesRegex(ValueError, "unsupported character-class syntax"):
            compile_glob(invalid_pattern)

    def test_glob_matching_handles_single_and_double_wildcards(self):
        doc = VALID_ENTRY.replace(
            "  - talos-rs/Cargo.toml\n  - .github/workflows/release*.yml",
            "  - talos-rs/Cargo.toml\n"
            "  - .github/workflows/release*.yml\n"
            "  - talos-rs/crates/orchestration/store/**\n"
            "  - a/**/b.rs",
        )
        self.write_entry("001-wildcards.md", doc)
        entries, errors = inspect_postmortems(self.root)
        self.assertEqual(errors, [])

        matched = match_postmortems(
            entries,
            [
                "talos-rs/Cargo.toml",
                ".github/workflows/release-preflight.yml",
                ".github/workflows/sub/release.yml",
                "talos-rs/crates/orchestration/store/src/lib.rs",
                "other/crates/store/src/lib.rs",
                "a/b.rs",
                "a/x/y/b.rs",
            ],
        )
        self.assertEqual(len(matched), 1)
        self.assertEqual(
            matched[0][1],
            [
                ".github/workflows/release-preflight.yml",
                "a/b.rs",
                "a/x/y/b.rs",
                "talos-rs/Cargo.toml",
                "talos-rs/crates/orchestration/store/src/lib.rs",
            ],
        )

    def test_baseline_rejects_deleted_or_reassigned_ids_and_allows_edits(self):
        self.write_entry("001-release-version.md")
        baseline = PostmortemBaseline(
            ids={
                "001": "001-release-version.md",
                "002": "002-dev-migrations.md",
            }
        )
        entries, errors = inspect_postmortems(self.root, baseline)
        self.assertTrue(any("Removed postmortem ID 002" in err for err in errors))
        self.assertEqual(next_postmortem_id(entries, baseline), "003")

        # Reassigning 002 to a different slug is rejected.
        self.write_entry("002-different-slug.md")
        _, errors = inspect_postmortems(self.root, baseline)
        self.assertTrue(any("Reassigned postmortem ID 002" in err for err in errors))

        # Restoring 002 with updated content is accepted.
        (self.root / "002-different-slug.md").unlink()
        self.write_entry(
            "002-dev-migrations.md",
            VALID_ENTRY.replace("Release branch diverged from main.", "Updated evidence."),
        )
        _, errors = inspect_postmortems(self.root, baseline)
        self.assertEqual(errors, [])

    def test_git_rename_matches_old_protected_path_and_baseline_reads_history(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ):
            repo = Path(tmp)
            # A pre-push hook can point Git at the invoking worktree even with cwd set.
            for name in _git(repo, "rev-parse", "--local-env-vars").splitlines():
                os.environ.pop(name, None)
            _init_git_repo(repo)
            pm_dir = repo / "docs" / "postmortem"
            pm_dir.mkdir(parents=True)
            (pm_dir / "README.md").write_text("# Postmortems\n", encoding="utf-8")
            (pm_dir / "001-store-guard.md").write_text(
                VALID_ENTRY.replace(
                    "  - talos-rs/Cargo.toml\n  - .github/workflows/release*.yml",
                    "  - talos-rs/crates/orchestration/store/**",
                ).replace("# Release version preparation", "# Store guard"),
                encoding="utf-8",
            )
            src = repo / "talos-rs/crates/orchestration/store/src/lib.rs"
            src.parent.mkdir(parents=True)
            src.write_text("pub fn keep() {}\n", encoding="utf-8")
            _git(repo, "add", ".")
            _git(repo, "commit", "-m", "chore: initial")
            base_sha = _git(repo, "rev-parse", "HEAD")

            # Move file completely out of the watched store directory.
            dst = repo / "other/moved_lib.rs"
            dst.parent.mkdir(parents=True)
            _git(repo, "mv", str(src.relative_to(repo)), str(dst.relative_to(repo)))
            _git(repo, "commit", "-m", "refactor: move store file")
            head_sha = _git(repo, "rev-parse", "HEAD")

            baseline = read_baseline(repo, base_sha)
            self.assertEqual(baseline.ids, {"001": "001-store-guard.md"})

            entries, errors = inspect_postmortems(pm_dir, baseline)
            self.assertEqual(errors, [])

            changed = changed_files_in_git(repo, base_sha, head_sha)
            self.assertIn("talos-rs/crates/orchestration/store/src/lib.rs", changed)
            self.assertIn("other/moved_lib.rs", changed)

            matched = match_postmortems(entries, changed)
            self.assertEqual(len(matched), 1)
            self.assertEqual(matched[0][0].id, "001")
            self.assertEqual(
                matched[0][1], ["talos-rs/crates/orchestration/store/src/lib.rs"]
            )


if __name__ == "__main__":
    unittest.main()
