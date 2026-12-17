# Contributing to Talos

[简体中文](CONTRIBUTING_zh.md)

Talos is built with AI coding agents as the default code implementers. Human
contributors provide product intent, design direction, decisions, and review;
they are not expected to write implementation code. Contributions from people
and agents are welcome when they follow the same repository contracts.

## Start with a decision-ready task

Use the **Agent task** issue form for new work. State the outcome, accepted
product/design decisions, constraints, non-goals, and observable acceptance
criteria. A task may be assigned directly to an agent instead of opened as an
issue, but preserve that same information in the prompt or plan.

The human owns product choices and approval boundaries. The agent owns repository
inspection, implementation, relevant tests and documentation, and an evidence-
based handoff. Ask for a decision only when unresolved ambiguity changes public
behavior, security, data, or product design; make routine implementation choices
from repository conventions.

[Development workflow](docs/development/DEVELOPMENT.md) · [Pull request template](.github/PULL_REQUEST_TEMPLATE.md)

## After merge

Confirm the PR is merged, then remove its local worktree, including ignored plans,
reports, screenshots, test data and build output. Delete its local and remote topic
branches and prune stale worktree registrations. Do not retain backup branches,
stashes, copied worktrees or local archives for the completed PR. Preserve unrelated
or unmerged work. Verify cleanup before reporting the task complete.

## CI and external contributions

- Fork pull request workflows require maintainer approval before they run. In
  **Settings → Actions → General**, set fork workflow approval to require
  approval for **all external contributors**; first-time-contributor-only approval
  is not sufficient for this policy. This is a repository setting and cannot be
  enforced by a workflow file alone.
- Public PR workflows use `pull_request`, read-only `GITHUB_TOKEN` permissions,
  and no repository secrets. Never move fork code into a privileged
  `pull_request_target` workflow or execute it with secrets.
- Secret-backed model and search-provider acceptance is available only through
  the maintainer-dispatched workflow on `main`. Private Cloud service-source
  scenarios remain local acceptance until their fixtures can be reproduced from
  public sources.
- Do not request, copy, or add personal access tokens for dependencies that are
  public or for release dispatch that the current repository workflow does not
  perform. Keep only credentials required by an active workflow, such as the
  release workflow's optional R2 publishing credentials.

PRs targeting branches other than `main` run repository policy and affected
module quality checks, including formatting, compilation and unit tests.
The shared Rust test archives and sandbox helper support these checks.
PRs targeting `main`, pushes to `main` and manual runs retain the full
change-based selection, including product feature combinations, installer,
platform and E2E checks. Retargeting a PR reevaluates the destination.

Keep PR checks deterministic and secretless. Run the full E2E suite locally
before release, including cases that require real models. If a regression test is disabled
because of an unresolved problem and has no other execution path, link its
tracking issue. For intentional exclusions, document the existing test entry
point or required environment instead.

[CI change selection](.github/scripts/ci_impact.py)

## Review standard

Review whether the change meets the accepted intent and contracts, not who typed
the code. The PR must make these facts easy to verify: what changed, why, which
decisions it follows, what was checked, what remains unverified, and whether a
human decision is still needed. Do not require a generic AI-authorship
declaration; this repository already treats agents as the expected implementers.
