# Lessons from merged work

Recurring lessons and incident regressions are tracked as structured, CI-validated
entries in [`docs/postmortem/`](docs/postmortem/README.md). Each entry records
*Symptom*, *Root Cause*, *Bad vs. Good Pattern*, and *Automated Guard*, along with
`paths:` globs used by `scripts/check_postmortems.py` during PR review.

## Current Postmortems

- [`001`](docs/postmortem/001-release-version-branching-and-snapshot-advance.md) — **Releases**: Prepare the formal version on `main` before branching and advance to the next snapshot only after publication succeeds.
- [`002`](docs/postmortem/002-dev-migrations-isolated-talos-home.md) — **Local development**: Run development builds with a separate `TALOS_HOME`.

## Adding a new entry

See [`docs/postmortem/README.md`](docs/postmortem/README.md) for the numbering
convention, template, and validation commands (`just check-postmortems`).
