<!-- reviewed-through: none (individual findings only) -->
# Lessons from merged work

Recurring lessons and incident regressions are tracked as structured, CI-validated
postmortems in [`docs/postmortem/`](docs/postmortem/README.md).

Append evidence to an existing postmortem, correct errors in place, and add a new
entry only for a distinct failure mode. Count distinct review dates; after three,
promote the rule to the relevant guide and link it here.

## Releases

- [`001`](docs/postmortem/001-release-version-branching-and-snapshot-advance.md) — **Prepare the formal version on `main` before branching and advance to the next snapshot only after publication succeeds.**

## Local development

- [`002`](docs/postmortem/002-dev-migrations-isolated-talos-home.md) — **Run development builds with a separate `TALOS_HOME`.**
