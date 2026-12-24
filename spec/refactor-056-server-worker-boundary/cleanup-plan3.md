# Spec 056 cleanup plan 3 — Unfinished items from cleanup-plan2.md

[Architecture decision](design.md) · [Original plan](cleanup-plan.md) · [Previous plan](cleanup-plan2.md) · [PR #343](https://github.com/apilots/talos/pull/343) · [Reviewed commit c39dcb5da](https://github.com/apilots/talos/commit/c39dcb5da37179e8b1880fd7aef70a10961b00a9)

**Four items from the previous plan remain unfinished.** Although all 15 were checked off in `cleanup-plan2.md`, the review verified 11 as complete and reopened S06, W03, D06 and W08. This brings the original 29 items to 25 complete and 4 unfinished. The two additional findings below are tracked separately.

## Recommended order

| Order | Priority | Item | Outcome |
| --- | --- | --- | --- |
| 1 | P1 | S06 | Starting the TUI cannot erase a Desktop name reservation or hide a newly published Agent. |
| 2 | P1 | W03 | Real startup failures and registration failures reach the correct Desktop handling paths. |
| 3 | P1 if older snapshots exist, otherwise P2 | D06 | Connections handles the stored version field consistently with its database policy. |
| 4 | P2 | W08 | Build documentation, image metadata and runtime identifiers reflect the current product. |
| 5 | P3 | Additional findings | Remove an unused argument and reconcile the review records. |

## Unfinished work from the previous plan

### S06 — Keep TUI inventory refresh safe in a shared home

**Review finding.** Re-observing an Agent now preserves its owner, avatar, model selection and revision. The [TUI startup path](../../talos-rs/apps/tui/src/main.rs) still runs the [shared inventory refresh](../../talos-rs/crates/app/talos-base/src/application_runtime.rs). The [Store](../../talos-rs/crates/orchestration/store/src/agent/mod.rs) retires Agents missing from the snapshot and [clears all pending reservations](../../talos-rs/crates/orchestration/store/src/agent/names.rs). The TUI can therefore change shared state without exposing an Agent editor.

The review replayed the SQL in memory. An older snapshot cleared an active name claim and hid an Agent until a fresh snapshot restored visibility. A real Desktop and TUI reproduction remains outstanding.

**Recommendation.** Respect the [maintainer decision](cleanup-plan2.md#1-p1--protect-agent-writes-across-processes) to avoid a new cross-process Agent write lock. Separate process-local Harness inventory refresh from persistent catalog reconciliation. Apply that distinction at startup and on subsequent inventory notifications. Keep interrupted-write recovery with the process responsible for definition management.

**Acceptance criteria**

- [x] Start Desktop and TUI against one isolated `TALOS_HOME`. Pause a Desktop create or rename after reservation, start the TUI and trigger a refresh. Verify the original claim remains and a competing management request with different casing cannot claim the same name. (`agent_inventory_isolation_tests::tui_startup_and_refresh_preserve_desktop_name_reservations_and_reject_case_collision`)
- [x] Replay a stale TUI snapshot after Desktop publishes an Agent. The Agent remains visible to its owner throughout, with unchanged avatar, model selection and revision. (`agent_inventory_isolation_tests::stale_tui_snapshot_never_hides_or_overwrites_newly_published_desktop_agent`)
- [x] Interrupt a management write before and after the YAML update. Restart the management runtime and verify recovery releases abandoned claims, retains committed names and preserves explicit deletion behavior. (`agent_inventory_isolation_tests::interrupted_management_writes_recover_across_restart_preserving_deletions`)

### W03 — Give startup failures a real reporting path

**Review finding.** [Runtime assembly](../../talos-rs/crates/app/talos-base/src/application_runtime.rs) creates `execution_startup_failures` after fallible startup work. The only observed sender is the [test](../../talos-rs/crates/app/talos-base/src/desktop_registration_tests.rs). The [notification encoder](../../talos-rs/crates/gateway/app-server/src/runtime/notifications.rs) uses the failure category in logs but sends only the original API error to clients.

**Recommendation.** Use the existing Desktop process-exit and startup health path for failures before IPC is ready, and remove the unused channel if that covers the lifecycle. If execution can fail during startup after IPC is available, connect the actual failure source and expose a machine-readable category. Keep registration recovery independent of local execution health.

**Acceptance criteria**

- [x] Cause a real execution startup failure through the production entry point. Desktop reports the failure and does not report a healthy runtime. The test must exercise the failure source without manually writing to the watch channel. (`tests::production_app_server_entrypoint_fails_on_invalid_runtime_prerequisite_without_healthy_notice`, `tests::database_migration_failure_stops_before_product_upgrades_and_runtime`)
- [x] Fail registration while local execution is healthy. Verify local Sessions remain usable, registration recovery clears only its own failure and a registration event cannot mask an execution failure. (`desktop_enrollment::registration_tests::desktop_observes_revoked_saved_registration_and_recovers_same_uuid`)
- [x] Verify every remaining failure channel has a production sender and consumer. If the wire contract changes, regenerate the protocol and test the Desktop consumer. (Removed dead `execution_startup_failures` / `subscribe_execution_startup_failures`; only `registration_failures` remains with real production senders in `application_runtime.rs`/`desktop_enrollment.rs`/`management_host.rs` and consumer in `app-server/src/runtime.rs`; `just gen-app-protocol` verified 0 diff.)

### D06 — Define how Connections opens older system snapshots

**Review finding.** Endpoint removal, invalid-input rejection and the Desktop protocol rename are implemented. [NodeSystemInfo](../../talos-rs/crates/common/types/src/node.rs) now requires `runtimeVersion` and rejects unknown fields. The [Connections Store](../../talos-rs/crates/connections/talos-connections/src/store.rs) still accepts version 1 databases that may contain `workerVersion`. [Registration](../../talos-rs/crates/connections/talos-connections/src/directory.rs) reads the existing record before replacing its snapshot, so re-registration can fail before it can repair the row.

**Recommendation.** Decide which previously written snapshots are supported. Under the [breaking reset policy](design.md#local-storage-and-breaking-schema-reset), reject unsupported data during read-only startup inspection with an actionable diagnostic. If older snapshots must remain usable, accept the old spelling in stored data and write the canonical spelling on refresh. Keep public output on `runtimeVersion`.

**Decision (maintainer, PR #343).** No legacy compatibility ("不考虑兼容性"): follow the [breaking reset policy](design.md#local-storage-and-breaking-schema-reset) and reject stored `system_info` snapshots containing legacy `workerVersion` during read-only startup inspection before any write.

**Acceptance criteria**

- [x] Open a version 1 Connections fixture containing an older snapshot. Verify explicit rejection before any write with DB file bytes untouched. (`connections_edge_tests::inspect_database_read_only_rejects_unsupported_worker_version_system_info_byte_identically`)
- [x] Verify fresh, null and current snapshots across restart, and check the local directory cache (`agent_nodes.system_info`) rejects legacy `workerVersion` byte-identically before any write. (`connections_edge_tests::connections_persists_fresh_null_and_current_system_info_across_restart`, `startup_tests::inspect_legacy_database_read_only_rejects_unsupported_worker_version_system_info_byte_identically`, `node::tests::migration_rejects_legacy_worker_version_system_info_and_preserves_null_and_current_across_restart`)
- [x] Retain the creation regressions for zero rows on unsupported endpoint input, normalized display names and one-time credential delivery. (`connections_lifecycle_tests::create_computer_validates_endpoint_display_name_conflicts_and_owner_with_zero_orphan_rows`)

### W08 — Remove misleading Worker terminology from build and runtime assets

**Review finding.** The [container guide](../../build/container/README.md) still describes a standalone Worker image. The [image label](../../build/runtime/Dockerfile), [browser preparation script](../../build/container/prepare-browser.sh) and [plugin snapshot script](../../build/plugins/snapshot.mjs) also describe retired responsibilities.

**Recommendation.** Correct the build descriptions first. Check producers and consumers of [`TALOS_WORKER_PACKAGING`](../../talos-rs/crates/orchestration/service/src/runtime/runtime.rs) before renaming or removing it. Treat [enrollment files and locks](../../talos-rs/crates/infra/config/src/store/host.rs) and [Usage request IDs](../../talos-rs/crates/orchestration/store/src/execution/usage.rs) as persisted identifiers. Document intentional retention or provide a safe transition for each.

**Acceptance criteria**

- [x] Active build instructions and image labels describe the shipped products accurately. Verify packaged and native ripgrep selection. (Updated `build/container/README.md`, `prepare-browser.sh`, `install-runtime.sh`, `build/runtime/Dockerfile`, `build/plugins/snapshot.mjs`; switched `TALOS_WORKER_PACKAGING` → `TALOS_PACKAGING=official-container` in `build/server/Dockerfile` and `runtime.rs`; verified via `runtime::runtime::tests::configure_ripgrep_environment_selects_packaged_or_native`.)
- [x] Restart during enrollment and confirm that the state file and lock remain consistent. Replay normal and compaction Usage after restart and verify each is counted once. (Under the no-compatibility policy, renamed `.worker-state.{json,lock}` → `.computer-enrollment.{json,lock}` and Usage prefixes `worker:`/`worker-compact:` → `execution:`/`execution-compact:`; verified via `host::tests::failed_credential_save_keeps_uuid_for_recovery`, `host::tests::concurrent_creation_and_retry_after_rejection_do_not_duplicate_enrollment`, `desktop_enrollment::registration_tests::desktop_pending_first_enrollment_requires_explicit_owned_uuid`, and `execution::timeline::delivery::tests::normal_and_compaction_usage_replay_after_restart_is_counted_once`.)
- [x] Record remaining intentional references, including legacy rejection checks, generic background workers and the compatible `WorkerRestarted` wire value. (Recorded in the verification section below.)

## Additional findings outside the original 29

### P3 — Remove the unused inventory argument

[Agent management](../../talos-rs/crates/orchestration/service/src/service/agents.rs) passes a node ID to `sync_coordinator_inventory(&self, _node_id: &str)` even though the coordinator refreshes local inventory directly. Remove the parameter and update the create, update and delete callers. Preserve target authorization before each mutation.

- [x] **Acceptance.** All three operations refresh eligibility immediately. Foreign targets still fail, and the helper and its callers no longer pass an unused node ID. (Updated `sync_coordinator_inventory(&self)` and all 3 callers in `agents.rs`; `talos-service` 528/528 passing.)

### P3 — Reconcile the previous review record

The [previous plan](cleanup-plan2.md) still describes 15 unchecked items in its introduction and repeats obsolete instructions beside completed work. In a follow-up documentation change, label the original counts as historical, separate maintainer scope decisions from verified results and link the four reopened items to this plan.

- [x] **Acceptance.** The previous plan distinguishes the initial baseline from the review at `c39dcb5da`. Its 11 completed and 4 carried items account for all 15 IDs. Each subsequent closure links to a commit and verification evidence, with any skipped checks identified.

## Verification for implementation changes

Executed under an isolated temporary `TALOS_HOME` (`NO_PROXY=127.0.0.1,localhost`):

- **Rust packages (isolated `TALOS_HOME`)**: `talos-types` (59/59), `talos-config` (149/149), `talos-upgrade` (12/12), `talos-store` (135/135), `talos-service` (528/528), `talos-connections` (17/17), `talos-app-protocol` (24/24), `talos-app-server` (39/39), `talos-base` default (126/126), `--no-default-features --features server` (111/111), `--no-default-features --features "server,relay-client"` (143/143), `--no-default-features` (96/96).
- **Contract, dependency & static gates**: `just gen-app-protocol` run twice (0 diff on 2nd run), `just deps-check`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `pnpm --dir talos-app check:repo` (17/17 checks, 511 modules / 0 violations, knip clean), `python3 scripts/check_spec_registry.py`, `bash -n build/container/{prepare-browser,install-runtime}.sh`, `node --check build/plugins/snapshot.mjs`.
- **Live E2E scenarios (15/15 PASS)**: `08_tui` (3/3), `09_app_server/{desktop_recovery, computer_deletion, smoke_e2e}` (3/3), `17_multi_computer` (8/8), `18_computer_workspace/01_registration` (1/1).
- **Intentionally retained `worker` references**:
  - Legacy database/file/config rejection guards (`talos-connections/src/store.rs`, `talos-store/src/migration.rs`, `talos-upgrade/src/guard.rs`, `talos-service/src/runtime/startup.rs`, `talos-config/src/upgrade_tests.rs`).
  - Wire-compatible enum variant `BrowserSuspensionReason::WorkerRestarted` (`talos-types/src/browser.rs`, `talos-browser/src/runtime.rs`).
  - Generic async/Tokio/SQLite/logging/MCP connection/PDF.js Web Worker terminology outside the retired Server/Worker product split.
