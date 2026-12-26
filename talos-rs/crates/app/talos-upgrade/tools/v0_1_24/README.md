# Offline 0.1.23 product home upgrade

This disposable operator tool runs from the reviewed source checkout on macOS or Linux.
Use Python 3.12 with `requirements.txt` in an isolated environment. Build the native
codec from `talos-rs` with `cargo build -p talos-upgrade --example upgrade-store`.
Use the same checkout and version throughout. A snapshot rehearsal stamps the snapshot
version. Use the release checkout for a release migration.

## Rehearsal

Start with an authorized disposable copy. Stop every client, scheduler and service using
the resolved home, including any independent Connections process. Disable automatic
updates and retain the old binaries. Inventory config overrides, symlinks, mounts,
external credentials, worktrees and workspaces. Keep source paths private. Use the
original operating system account and a new private sibling directory on the same
volume. Supply each external resource via a repeated `--backup` option. Symlinks
are preserved as links. Include their external targets separately.

Before copying, confirm no process holds the two databases or the upgrade locks.
Keep existing lock files. A lock filename alone does not establish an active writer.
Only refused browser IPC sockets at `browser/ipc/<32 lowercase hex digits>/mcp.sock`
are omitted during locked preparation. Leave the original sockets alone. Other
special files require operator investigation before preparing a disposable copy.
Verify link targets and avoid symlinks in database, auth, log, ledger and YAML paths.
Confirm the 0.1.23 ledger has no pending upgrade, no target `data/history` exists,
and resolve any `.computer-enrollment.json` using the prior product before migration.
Review YAML overrides, matching HTTPS endpoints and CA references privately. Check
that a saved absolute credential reference resolves to its regular protected
`.credential` file under the selected home's `conf`. Adjust paths on a rehearsal
copy only. Never print secrets or copy credentials into the report.

From this directory, with the explicit paths pointing at the disposable copy, run

```sh
python offline.py prepare --home "$HOME_COPY" --run "$PRIVATE_RUN" \
  --backup "$EXTERNAL_WORKSPACE"
```

For an external YAML override, add `--config "$CONFIG_COPY"`. This places the
converted configuration in the staged home. Remove the override before using that
home. Keep absolute credential references consistent with the intended home.
For the official origin change, verify the new TLS chain with the intended trust
roots independently. Only after verification, add `--tls-verified` on a fresh run.
This option records operator confirmation and performs no network request.

The tool takes both existing upgrade locks, inventories the frozen files, copies
them into private backups, verifies a restore, and replays committed WAL records
using SQLite backup on the restore. It builds a staged database and configuration.
The original registration for the retired issuer and old sign-in grant remain in
the protected backup and original home. Private same-issuer registrations retain
their credentials. Independent Connections files are copied into a separate
snapshot, including SQLite sidecars. Keep Connections stopped through the rollback
window whenever possible. If it ran after activation, stop it and take a fresh
consistent backup of its database, sidecars, configuration and logs before rollback.
After rollback, the original home contains the earlier Connections snapshot. Restore
and verify the latest independent backup before restarting Connections. The exchanged
directory retains post-activation data privately.

Exit 2 means pending dispositions. Exit 1 means preparation or switching failed.
Keep the private run for diagnosis. Inspect `manifest.json` and `report.json`
locally. Resolve every pending item, reconcile keys, owners, history, event counts,
relationships and automations, and obtain sign-off. Repeat preparation with a
new run directory after any change. Keep all writers stopped between commands.

## Switch and recovery

Rehearse both commands on copies before any separately authorized live switch.

```sh
python offline.py activate --home "$HOME_COPY" --run "$PRIVATE_RUN"
python offline.py rollback --home "$HOME_COPY" --run "$PRIVATE_RUN"
```

Activation rechecks the inventories under both homes' locks and atomically exchanges
directories. It reopens the database before updating the version ledger. If interrupted,
inspect both inventories before proceeding. Start one owner with the matching build,
sign in again, enroll once, and verify continuity before starting other clients.
For rollback stop all writers again, retain any new data privately, exchange back to
the unchanged original, and restore matching binaries and external configuration.
The tool leaves external resources in place. Restore changed external resources
separately from their numbered backups using the private manifest. Do not run old
binaries against the converted database. Retain every backup until explicit acceptance.

## Per-item disposition

Review the private manifest, restored backups and full report. In a private copy
of `report.json` outside the source paths, edit only `review.items`. For each
accepted item copy its exact `required` action into `disposition`. Leave undecided
entries blank. Only eligible items appear in the review section.

* `preserve-counters-read-only` requires an exhausted recovery search and explicit
  acceptance of retained counters without invented messages.
* `verified-provider-read-only` requires independent confirmation of owner, provider
  and generation. No remote execution is restored.
* `archive-unmatched-usage` retains usage in the verified backup when the product session
  is absent and execution is absent or retired with matching ownership.
* `archive-entire-turn:<id>` holds every event of that oversized Turn offline.
  Verify the original Turn in the backup and accept the read-only history gap.
* `preserve-additional-history-read-only` retains all reconciled events outside
  the execution cursor without enabling execution.
* `archive-remote-project-location` keeps the remote directory offline. Verify
  its sole read-only session and owner. Never map it to a local path.
* `archive-remote-file-metadata` requires confirmation of a separate remote body
  backup, matching ownership and no dependent references. Only metadata is local.
* `abandon-missing-remote-attachment-body` accepts the loss of one referenced
  attachment after verifying its owner, remote peer and missing content. Confirm
  each `file:<id>` separately. Messages retain their text and original file IDs.
  The attachment cannot be opened. No placeholder file is created. Keep the
  original metadata in the protected backup. A related remote project still
  requires its own independent location decision.
* `archive-unused-agent` keeps an unused definition with no linked conversation
  in the private backup. Confirm no external automation depends on it.

Repeat preparation with the edited copy and the original backup, override and
verified TLS options.

```sh
python offline.py prepare --home "$HOME_COPY" --run "$NEW_PRIVATE_RUN" \
  --review "$REPORT_COPY"
```

The new preparation recomputes both fingerprints and eligible actions. Decisions
apply only to unchanged inputs and results. Unresolved items and other errors
continue to block activation.
