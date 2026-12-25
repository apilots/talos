# Postmortem Template & Workflow

Structured postmortems turn recurring production, release, and E2E regressions into
searchable engineering guardrails. See [`LESSONS.md`](../../LESSONS.md) for the
current index and promotion policy.

## Naming & Numbering

- Place each entry directly under `docs/postmortem/` as `NNN-<slug>.md`:
  - `NNN` is a zero-padded three-digit ID starting at `001` (`000` is invalid).
  - `<slug>` is lowercase ASCII kebab-case (`[a-z0-9]+(?:-[a-z0-9]+)*`).
  - IDs are unique and never deleted or reassigned (enforced against Git history via `--base`).
- Find the next available ID with:

```bash
python3 scripts/check_postmortems.py --next
```

## Required Metadata & Sections

Every postmortem must start with YAML frontmatter containing a non-empty `paths:`
YAML block list (`- <pattern>` per line, no inline `#` comments) of repo-relative
glob patterns using only `*`, `?`, and `**`, followed by a level-1 title and four
required level-2 sections with non-empty content:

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

Validate all postmortem entries (optionally checking ID immutability against a Git baseline):

```bash
just check-postmortems
# or
python3 scripts/check_postmortems.py --base origin/main
```

Check which postmortems apply to changed files in a branch or PR (also validates entries and baseline IDs):

```bash
python3 scripts/check_postmortems.py --match-changed origin/main
python3 scripts/check_postmortems.py --paths talos-rs/Cargo.toml justfile
```
