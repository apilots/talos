---
date: 2026-12-15
paths:
  - talos-rs/Cargo.toml
  - scripts/check-release-version.sh
  - scripts/generate-release-notes.sh
  - .github/workflows/release*.yml
  - docs/development/RELEASE.md
---

# Release version preparation and snapshot advancement

## Symptom

- After `v0.1.20` shipped, `main` (`2dd17d138b7436df6836f76f005922156e646ece`, `talos-rs/Cargo.toml`) still declared `0.1.20-SNAPSHOT` instead of advancing to `0.1.21-SNAPSHOT` (2026-12-07).
- Because the `v0.1.20` preparation commit landed only on the release branch and not on `main`, the next release notes generator rejected the missing ancestry (2026-12-15).

## Root Cause

Version preparation was committed directly to a diverged release branch rather than on `main` before branching, and the post-publication snapshot bump on `main` was missed. Release tooling relies on linear ancestry from `main` to compute release notes and validate monotonic version progression.

## Bad vs. Good Pattern

**Bad:**
- Cut a release branch first, bump the formal version only on that branch, and leave `main` on the old `-SNAPSHOT` version after publication.

**Good:**
- Prepare the formal release version on `main` before creating or tagging the release branch.
- Advance `main` to the next `<next>-SNAPSHOT` version only after publication succeeds, keeping release ancestry intact.

## Automated Guard

- `scripts/check-release-version.sh --metadata` runs in `.github/workflows/change-policy.yml` to validate version metadata consistency.
- `scripts/generate-release-notes.sh` verifies tag/commit ancestry before generating notes, and `scripts/run-pre-push-checks.sh` validates annotated release tags against `talos-rs/Cargo.toml`.
