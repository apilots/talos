# Postmortem Registry

Structured postmortems turn recurring production, release, and E2E regressions into
searchable engineering guardrails. During PR review, `scripts/check_postmortems.py`
maps changed repository paths to relevant postmortems using each entry's `paths:`
globs.

## Naming & Numbering

- Place each entry directly under `docs/postmortem/` as `NNN-<slug>.md`:
  - `NNN` is a zero-padded three-digit ID starting at `001` (`000` is invalid).
  - `<slug>` is lowercase ASCII kebab-case (`[a-z0-9]+(?:-[a-z0-9]+)*`).
  - IDs are unique and never reused.
- Find the next available ID with:

```bash
python3 scripts/check_postmortems.py --next
```

## Required Metadata & Sections

Every postmortem must start with YAML frontmatter containing a non-empty `paths:`
list of repo-relative glob patterns (`*`, `**`, `?`), followed by a level-1 title
and four required level-2 sections with non-empty content:

```markdown
---
date: YYYY-MM-DD
paths:
  - path/to/file.rs
  - path/to/module/**
---

# Short descriptive title

## Symptom

What failed, how it surfaced to users or CI, and observable evidence (dates, commits, PRs).

## Root Cause

The underlying mechanism that allowed the defect to occur.

## Bad vs. Good Pattern

Concrete contrast showing the anti-pattern to avoid and the invariant or pattern to follow.

## Automated Guard

The test, lint, script, type boundary, or CI check that prevents recurrence (or the tracked gap if manual).
```

## Validation & PR Path Matching

Validate all postmortem entries:

```bash
just check-postmortems
# or
python3 scripts/check_postmortems.py
```

Check which postmortems apply to changed files in a branch or PR:

```bash
python3 scripts/check_postmortems.py --match-changed origin/main
python3 scripts/check_postmortems.py --paths talos-rs/Cargo.toml justfile
```

## Index

| ID | Postmortem | Covered paths |
| --- | --- | --- |
| `001` | [Release version preparation and snapshot advancement](001-release-version-branching-and-snapshot-advance.md) | `talos-rs/Cargo.toml`, release scripts & workflows |
| `002` | [Isolate development migrations with a separate `TALOS_HOME`](002-dev-migrations-isolated-talos-home.md) | `talos-rs/crates/orchestration/store/**`, `justfile`, dev docs |
