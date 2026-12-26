---
date: 2026-12-07
paths:
  - talos-rs/crates/orchestration/store/**
  - justfile
  - docs/development/DEVELOPMENT.md
---

# Isolate development migrations with a separate `TALOS_HOME`

## Symptom

- Running a development build against the default `TALOS_HOME` applied development database migration `202612030001` to the daily-use SQLite database, which then blocked startup for both the installed `v0.1.20` CLI and Desktop app (2026-12-07).

## Root Cause

SQLite schema migrations are forward-only. When an unreleased development binary shares `TALOS_HOME` with a stable daily-use installation, it upgrades the live database schema to a version unknown to the released binary, causing startup migration checks to fail.

## Bad vs. Good Pattern

**Bad:**
- Run `cargo run`, `just dev-server`, or local database tests with the default `~/.talos` (`TALOS_HOME` unset) on a machine that also runs released CLI or Desktop binaries.

**Good:**
- Point local development runs to a dedicated directory via `TALOS_HOME=/tmp/talos-dev` (or a per-worktree path), keeping development databases isolated from daily-use state.

## Automated Guard

- `just test` in `justfile` allocates a fresh temporary `TALOS_HOME` (`mktemp -d`) and unsets `TALOS_CONFIG` and `TALOS_DB_URL` before running Nextest so test binaries never touch the user's daily-use database.
- Manual `dev-server` / `dev-connections` runs should still set an isolated `TALOS_HOME`.
