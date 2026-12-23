# Spec 056 cleanup plan 2 — Unfinished work from the first review

[Previous cleanup plan](cleanup-plan.md) · [Architecture decision](design.md) · [PR #343](https://github.com/apilots/talos/pull/343)

**The previous plan is incomplete.** Of its 29 items, 14 met their code objectives, 6 were partially implemented and 9 remained open. The 15 unchecked items below carry forward their original IDs. New review findings are tracked separately.

The first plan reviewed `1cda49755`. This follow-up reviewed [`9784e8d15`](https://github.com/apilots/talos/commit/9784e8d150b047cfd1dad3e75f73249f8f681bb5) and checked the subsequent [preview fixture fix](https://github.com/apilots/talos/commit/81d98fbbdb0f02a191df785d0c65729fd24ada66). That fix changed only the E2E fixture and left the 29 item assessments unchanged.

| Area | Complete | Partial | Open | Carried forward |
| --- | ---: | ---: | ---: | ---: |
| Coordinator | 3 | 3 | 0 | 3 |
| Worker and Managed naming | 0 | 0 | 8 | 8 |
| DTOs and contracts | 5 | 2 | 0 | 2 |
| Persistence and recovery | 6 | 1 | 1 | 2 |
| **Total** | **14** | **6** | **9** | **15** |

“Complete” records the implementation observed in this review. The final section identifies runtime evidence still needed. Mark a carried item complete only after checking its acceptance criteria.

## Unfinished items carried over from cleanup-plan.md

Work through the sections in order. Protect shared data first, then simplify local execution, rename internal concepts, switch public contracts and decide whether to keep the remaining single-value column.

### 1. P1 — Protect Agent writes across processes

- [x] **S06 — Done (scoped by maintainer decision below).** Name reservations still protect concurrent writes. Make inventory reconciliation safe when Desktop and CLI share a `TALOS_HOME`. Keep reservations until a replacement provides equivalent protection.

The [inventory guard](../../talos-rs/crates/orchestration/service/src/service/agent_inventory.rs) uses [process-local locks](../../talos-rs/crates/common/agent-protocol/src/keyed_locks.rs). A second process can refresh its inventory between a name reservation and publication. [Reconciliation](../../talos-rs/crates/orchestration/store/src/agent/names.rs) deletes every pending reservation. The [Store](../../talos-rs/crates/orchestration/store/src/agent/mod.rs) also retires Agents missing from a snapshot and resets presentation metadata when it observes a retired Agent again. The YAML file lock covers the definition edit alone.

The review replayed the current SQL against an in-memory SQLite database. These results demonstrate the effects of the write order. A real two-process reproduction is still needed.

| Simulated order | Observed result |
| --- | --- |
| A reserves `Reviewer`, then B tries `REVIEWER` | B sees a conflict. |
| A reserves the name, B refreshes an older inventory, then B tries the same name | The reservation disappears and B can claim the name. |
| A stale snapshot omits an existing Agent, then a fresh snapshot restores it | The owner becomes empty, avatar fields become null and revision falls from 3 to 0. |

**Acceptance.** Run Desktop and CLI against one isolated home. Pause a create or rename after reservation, refresh from the second process and retry the same name with different casing. Only one writer may succeed. Replay an older snapshot after publication and verify that the owner, avatar, model selection and revision survive. Interrupt a write between YAML and SQLite, restart and verify recovery with no leaked reservation. Record why any retained `pending` state is necessary.

**Decision (maintainer, PR #343).** No cross-process Agent write lock. The TUI (`talos`) is only the Agent harness and has no entry to create, rename or delete Agent definitions; only Desktop and Web manage definitions. The single shared-`TALOS_HOME` concurrency case between TUI and Desktop is two processes opening the same Session, which the existing Session lock already reports. `pending` reservations remain to keep YAML and SQLite publication consistent within one process and to recover from an interrupted write. Scope for this PR: remove unused `_node_id` Store parameters and, where it is a local change, stop a re-observed Agent from losing its owner, avatar, model selection and revision.

### 2. P2 — Finish local coordination

- [x] **C02 — Done.** `Coordinator::with_local_execution` receives local dependencies at assembly; an unavailable registry fails with `ServiceUnavailable`. Candidate enumeration and sorting are gone. Replace the remaining mutable `register_node()` path with local dependencies supplied at assembly. Preserve explicit behavior when execution is unavailable.
- [x] **C03 — Done.** `ensure_new_session_eligible` replaces `select_execution_node()`; foreign targets and binding mismatches are rejected. Foreign nodes are rejected. Replace the string-returning `select_execution_node()` and preferred-node branch with local eligibility checks. Keep Session, Agent and Workspace binding validation.
- [x] **C04 — Done.** New conversations require an enabled Agent with an available Provider; existing bindings never switch and retired Agents' Sessions stay readable (`standalone_server_without_connections_enforces_runtime_eligibility_and_history`). Local inventory refresh exists. Make the distinction between new-session eligibility and an existing binding explicit. The refresh currently collects every Agent ID, including disabled Agents and those without an available Provider. Preserve the checks already performed by the Harness.
- [x] **D05 — Done.** `agent_inventory()` / `agent_inventory_updates()` / `refresh_agent_inventory()` replace the deployment operations. The `Deployment` DTO is gone. After C04, replace `deployments()`, `deployment_updates()`, `deployment_ids` and `update_deployments()` with local Agent inventory operations.

See the [registry](../../talos-rs/crates/orchestration/service/src/coordinator/registry.rs), [Coordinator](../../talos-rs/crates/orchestration/service/src/coordinator/coordinator.rs) and [runtime inventory](../../talos-rs/crates/orchestration/service/src/runtime/metrics.rs).

**Acceptance.** Start a standalone Server without Connections. Change Agent definitions while it runs. Verify that newly disabled or unavailable Agents cannot accept a new conversation, existing bindings never silently switch Agents and wrong-user or foreign-target requests fail. Preserve the ability to read historical Sessions after Agent retirement.

### 3. P2 — Replace old runtime names

- [x] **W01 — Done.** Renamed `worker` and `build_worker` (`build_execution_runtime` / `execution_runtime`) across Rust runtime, service, and tests.
- [x] **W02 — Done.** Replaced `worker_rpc` (`execution_host`) and `for_each_submit_rpc!` (`for_each_environment_method!`), preserving configuration reload reservations and legacy config rejection tests.
- [x] **W03 — Done.** Renamed `worker_registration` (`connections_session`), split `worker_failures` into `registration_failures` and `execution_startup_failures`, and emitted distinct failure diagnostics over `desktop/computer/failed`.
- [x] **W04 — Done.** Renamed `worker_environment`, `worker_environment_context`, `ensure_worker_access`, `WorkerToolEnvironment`, `node_environment`, and `refresh_node_inventory` (`AgentCoordinator::refresh_agent_inventory`, unused node ID removed) to local environment and authorization names.
- [x] **W05 — Done.** Renamed `reconcile_worker_events`, `refresh_worker_state`, and `recover_worker_settlements` to `reconcile_execution_events`, `refresh_execution_state`, and `recover_pending_settlements`.
- [x] **W06 — Done.** Renamed `WorkerPreviewRequest`, `WorkerPreviewResponse`, `WorkerDesktopOpen`, and `PreviewWorker` to `PreviewResourceRequest`, `PreviewResourceResponse`, `DesktopSessionOpen`, and `PreviewHost`.
- [x] **W07 — Done.** Replaced `NodeType::Managed` and `NodeType::Personal` with `RuntimePolicy::{SharedServer, PersonalDesktop}`, preserving authorization, shared-home ownership, OAuth callbacks, and relay teardown behavior.
- [x] **W08 — Done.** Updated diagnostics, schema descriptions, comments, fixtures, translations, docs, and UI copy across Rust, `talos-app`, `talos-e2e`, `scripts/`, and `docs/`, while preserving generic background/Web Worker terminology, legacy rejection checks, and the wire-compatible `BrowserSuspensionReason::WorkerRestarted` variant.

Start with [runtime assembly](../../talos-rs/crates/app/talos-base/src/application_runtime.rs), [environment methods](../../talos-rs/crates/common/agent-protocol/src/environment.rs) and [Turn completion](../../talos-rs/crates/orchestration/service/src/turn/service/completion.rs).

**Acceptance.** Review remaining Worker references by purpose. Exercise both runtime modes, startup failure reporting, configuration reload, preview, desktop access and Turn recovery. Complete the public portions of W03, W07 and W08 in the next step.

### 4. P2 — Complete the public contract change

- [x] **D06 — Done.** Removed `CreateNodeRequest.endpoint`, `NodeInfo.endpoint`, and the misleading HTTPS comment in [Computer types](../../talos-rs/crates/common/types/src/node.rs) while preserving explicit 400 `InvalidRequest` rejection of non-null `endpoint` (0 rows written). Switched all Desktop IPC methods/events/DTOs (`desktop/computerIdentity`, `desktop.computerIdentity()`, `desktop/computerEnroll`, `desktop/computer/{ready,failed}`, `DesktopComputer*`) and `NodeSystemInfo.runtimeVersion` across Rust, generated TS protocol (`just gen-app-protocol` zero diff on 2nd run), Desktop IPC guard, SDK, Web, translations, and E2E drivers; verified end-to-end across restarts in `09_app_server/desktop_recovery`, `18_computer_workspace/01_registration`, and `22_workspace_resources/02_desktop_resources`.

Update the [manifest](../../talos-rs/crates/gateway/app-protocol/src/manifest.rs), [notifications](../../talos-rs/crates/gateway/app-protocol/src/notifications.rs), [IPC guard](../../talos-app/desktop/src/ipc-guard.ts), SDK, Web, translations and E2E drivers together. These changes belong to the existing IDs above.

| Existing contract | Proposed change |
| --- | --- |
| `desktop/workerIdentity`, `desktop.workerIdentity()` | `desktop/computerIdentity`, `desktop.computerIdentity()` |
| `desktop/workerEnroll` | `desktop/computerEnroll` |
| `desktop/worker/ready`, `desktop/worker/failed` | `desktop/computer/ready`, `desktop/computer/failed` |
| `DesktopWorkerIdentityResponse`, `DesktopWorkerEnrollParams` | `DesktopComputerIdentityResponse`, `DesktopComputerEnrollParams` |
| `NodeSystemInfo.workerVersion` | `NodeSystemInfo.runtimeVersion` |
| `CreateNodeRequest.endpoint`, `NodeInfo.endpoint` | Remove both fields. |

**Acceptance.** Exercise raw HTTP and the management client. A request with a non-null endpoint creates zero rows. A trimmed name creates one Computer and delivers its credential once. Reject a conflicting name or mismatched owner. Verify IPC identity, enrollment, notifications and version display after restart. Account for supported stored `system_info` snapshots and serialized runtime roles before switching formats.

### 5. P3 — Decide whether to persist the Session kind

- [x] **S03 — Done.** The [single-node schema](../../conf/migrations/sqlite/0001_init.sql) no longer persists `sessions.session_kind`; the Store derives `SessionKind::Standard` on read. A Store test covers the public shape across creation, listing, database reopen and Fork.

**Acceptance.** Preserve the public Session shape across creation, listing, restart and Fork. If removing the column, update all Store projections and writes together. Follow the [storage reset policy](design.md#local-storage-and-breaking-schema-reset) and preserve applied migration checksums for supported released databases.

## Completed items from the previous plan

| IDs | Verified implementation |
| --- | --- |
| C01 | One local registration replaces the per-node map. C02 covers the remaining setter. |
| C05 | Profile retention reads only the local Computer and preserves batch limits and pause controls. |
| C06 | ProjectService no longer accepts unused environment arguments. Access checks and directory validation remain. |
| D01, D02, D03 | Removed `WorkerEnrollmentResponse`, `NodePage` and `ListNodesRequest`, including obsolete exports. |
| D04, D07 | Removed the combined update chain and redundant Computer management re-exports from `agent-protocol`. |
| S01, S02 | Projects have no intermediate state column. Name and directory are required, with directory uniqueness per owner. |
| S04 | Timeline queries, indexes, triggers and cursors use `execution_event_offset`. Public sequences retain their independent `2^50` base. |
| S05 | Registration removal leaves business records in place. The row bounds and completion marker are gone. [Continuity tests](../../talos-rs/crates/app/talos-base/src/desktop_registration_continuity_tests.rs) cover re-enrollment, history, continued Turns, Projects and Agents. |
| S07, S08 | Sessions and Projects no longer persist `execution_node_id`. Agent identity and name indexes no longer include `node_id`. |

## Additional review findings outside the 29 items

**Done — Redundant execution checks and arguments.** Removed `ensure_execution_product_binding()`, `ensure_session_source()`, unused Agent Store `node_id` arguments, unused Turn execution-node forwarding and discarded Project environment fetches; ownership checks remain in `access/service.rs` (`ensure_session_visibility`) and `Coordinator::validate_session_binding`. Original finding: [Session execution checks](../../talos-rs/crates/orchestration/service/src/session/execution_boundary.rs) named `ensure_execution_product_binding()` and `ensure_session_source()` unconditionally return success. Trace their callers and verify ownership checks before removing them. Review unused Agent Store `_node_id` arguments, Turn execution ID forwarding and [Project access](../../talos-rs/crates/orchestration/service/src/access/service.rs) calls that discard the environment. Preserve their authorization and availability checks.

**Resolved after review — Web Preview fixture.** The [failed job](https://github.com/apilots/talos/actions/runs/51249934685/job/158310017559) enrolled two Computers as `Preview Computer` under the same owner. Commit `81d98fbbd` gives the second Computer a distinct display name. The [Web Preview rerun](https://github.com/apilots/talos/actions/runs/51254583069/job/158333307018) and [module gates](https://github.com/apilots/talos/actions/runs/51254583069) passed.

## Evidence required to close the follow-up

1. **S06 & S05 continuity (Verified).**
   - `S06` (scoped by maintainer decision above): added `interrupted_agent_write_recovers_after_restart_without_leaking_pending_reservations` ([agent_catalog_tests.rs](../../talos-rs/crates/orchestration/service/src/service/agent_catalog_tests.rs)) verifying interrupted rename/create recovery across file-backed SQLite + `talos.yaml` restart with zero leaked `pending` reservations, alongside `reobserving_retired_agent_preserves_presentation_while_explicit_delete_clears_it` ([store_tests.rs](../../talos-rs/crates/orchestration/store/src/agent/store_tests.rs)) and `multiple_pending_names_preserve_the_observed_binding_and_recover_independently` ([names_tests.rs](../../talos-rs/crates/orchestration/store/src/agent/names_tests.rs)).
   - `S05`: added [desktop_registration_continuity_edge_tests.rs](../../talos-rs/crates/app/talos-base/src/desktop_registration_continuity_edge_tests.rs) (6/6 passing) covering repeated removal, process restart, interruption during removal, stale lease/revoked credential rejection, cross-account isolation, and owner-readable Workspace files after removal and restart.
2. **Persistence, isolation & schema gates (Verified — 42/42 targeted + full crate suites under isolated `TALOS_HOME`).**
   - `talos-store` (24 targeted / 133 total) and `talos-service` (18 targeted / 527 total) verified Session visibility, Clear generations, Fork, delivery cursors, exactly-once Usage and Automation effects across restarts, fresh initialization (`0001_init.sql`), and byte-identical rejection of incompatible legacy databases (`talos-upgrade` 11/11).
3. **Isolated `TALOS_HOME` Rust packages & static gates (Verified).**
   - Under an isolated temporary `TALOS_HOME` (`NO_PROXY=127.0.0.1,localhost`): `talos-types` (59/59), `talos-config` (149/149), `talos-upgrade` (11/11), `talos-store` (133/133), `talos-service` (527/527), `talos-gateway-http` (76/76), `talos-app-protocol` (24/24), `talos-app-server` (39/39), `talos-connections` (15/15), `talos-base` default (122/122, 3 ignored E2E), `talos-base` `--no-default-features --features "server,relay-client"` (139/139, 3 ignored), and `--features "relay-client"` (122/122, 3 ignored).
   - `just gen-app-protocol` ran twice with zero diff on the second run; `just deps-check`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `pnpm --dir talos-app check:repo` / `ci:frontend-app`, and `python3 scripts/check_spec_registry.py` all passed.
4. **Live multi-Computer, Desktop, Docker & skipped prerequisites (Verified — 22/22 live E2E scripts + dual Docker builds).**
   - `08_tui` (3/3 PASS — preserves TUI `embedded` boundary), `09_app_server/{computer_deletion, desktop_recovery, smoke_e2e}` (3/3 PASS — `D06` `desktop/computerIdentity` & `runtimeVersion` across restart), `17_multi_computer` (8/8 PASS — `C02`–`C04`, `D05`, `W01`–`W08` routing, enrollment, revocation, collaboration, lease expiry, RPC boundaries), `18_computer_workspace/{01_registration, 06_workspace, 11_product_ui, 12_output_logs, 13_local_without_cloud}` (5/5 PASS — `D06` `desktop/computerEnroll`, `S05` local history & remote access), `22_workspace_resources` (2/2 PASS — `D06` UI `runtimeVersion`), `23_browser_container/02_docker_server` (1/1 PASS against freshly built `build/server/Dockerfile` + smoke-checked `build/connections/Dockerfile`), and `talos-tools` ignored `sandbox_e2e_tests::tool_environment_path` (1/1 PASS).
   - Skipped due to verified host prerequisites: `21_resource_preview` (`missing_soffice` on macOS host; covered on Linux CI runners) and `15_tui_install/02_linux_docker` (`TUI_INSTALL_PRODUCT_DIR` Linux release tarball not staged locally).
