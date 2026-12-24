# Spec 056 cleanup plan 2 — Unfinished work from the first review

[Previous cleanup plan](cleanup-plan.md) · [Follow-up plan 3](cleanup-plan3.md) · [Architecture decision](design.md) · [PR #343](https://github.com/apilots/talos/pull/343)

**Historical review baseline (`9784e8d15` / `81d98fbbd`).** At the time this plan was written, 14 of the original 29 items from `cleanup-plan.md` had met their code objectives, 6 were partially implemented and 9 remained open (15 items carried forward below). New review findings were tracked separately.

**Reconciliation at [`c39dcb5da`](https://github.com/apilots/talos/commit/c39dcb5da37179e8b1880fd7aef70a10961b00a9).** Subsequent review verified **11 of the 15 carried items as complete** (`C02`, `C03`, `C04`, `D05`, `S03`, `W01`, `W02`, `W04`, `W05`, `W06`, `W07`) and **reopened 4 items** (`S06`, `W03`, `D06`, `W08`) into [cleanup-plan3.md](cleanup-plan3.md). Those 11 completed items plus 4 reopened items account for all 15 carried IDs (bringing the original 29 items to 25 complete and 4 tracked in `cleanup-plan3.md`).

| Area | Baseline complete (`9784e8d15`) | Baseline partial | Baseline open | Carried forward | Verified at `c39dcb5da` | Reopened in `cleanup-plan3.md` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Coordinator | 3 | 3 | 0 | 3 | 3 (`C02`–`C04`) | 0 |
| Worker and Managed naming | 0 | 0 | 8 | 8 | 6 (`W01`, `W02`, `W04`–`W07`) | 2 (`W03`, `W08`) |
| DTOs and contracts | 5 | 2 | 0 | 2 | 1 (`D05`) | 1 (`D06`) |
| Persistence and recovery | 6 | 1 | 1 | 2 | 1 (`S03`) | 1 (`S06`) |
| **Total** | **14** | **6** | **9** | **15** | **11** | **4** |

## Carried items from cleanup-plan.md

### 1. P1 — Protect Agent writes across processes

- [ ] **S06 — Reopened in [cleanup-plan3.md](cleanup-plan3.md#s06--keep-tui-inventory-refresh-safe-in-a-shared-home).**
  - **Maintainer scope decision (PR #343).** No cross-process Agent write lock. The TUI (`talos`) is only the Agent harness and has no entry to create, rename or delete Agent definitions; only Desktop and Web manage definitions. The single shared-`TALOS_HOME` concurrency case between TUI and Desktop is two processes opening the same Session, which the existing Session lock already reports. `pending` reservations remain for single-process YAML/SQLite consistency and crash recovery.
  - **Verified at `c39dcb5da` (`32626754f`, `7fb9a428a`, `ea32b359c`).** Removed unused `_node_id` Store parameters, preserved owner/avatar/model selection/revision when re-observing a retired Agent, and added single-process interrupted-write recovery coverage.
  - **Reopened gap.** TUI startup and refresh still triggered shared SQLite inventory reconciliation; tracked and closed in [cleanup-plan3.md](cleanup-plan3.md#s06--keep-tui-inventory-refresh-safe-in-a-shared-home).

### 2. P2 — Finish local coordination

- [x] **C02 — Verified (`7fb9a428a`).** `Coordinator::with_local_execution` receives local dependencies at assembly; an unavailable registry fails with `ServiceUnavailable` and the mutable `register_node()` path is removed.
- [x] **C03 — Verified (`7fb9a428a`).** `ensure_new_session_eligible` replaces `select_execution_node()`; foreign targets and binding mismatches are rejected while Session, Agent and Workspace binding validation stays intact.
- [x] **C04 — Verified (`7fb9a428a`, `ca8e4da6b`, `c39dcb5da`).** New conversations require an enabled Agent with an available Provider; existing bindings never switch and retired Agents' Sessions remain readable (`server_without_connections_enforces_runtime_eligibility_and_history`).
- [x] **D05 — Verified (`7fb9a428a`).** `agent_inventory()`, `agent_inventory_updates()` and `refresh_agent_inventory()` replace the retired deployment operations and `Deployment` DTO.

See the [registry](../../talos-rs/crates/orchestration/service/src/coordinator/registry.rs), [Coordinator](../../talos-rs/crates/orchestration/service/src/coordinator/coordinator.rs) and [runtime inventory](../../talos-rs/crates/orchestration/service/src/runtime/metrics.rs).

### 3. P2 — Replace old runtime names

- [x] **W01 — Verified (`ddad223ca`).** Renamed `worker` and `build_worker` (`build_execution_runtime` / `execution_runtime`) across Rust runtime, service and tests.
- [x] **W02 — Verified (`ddad223ca`).** Replaced `worker_rpc` (`execution_host`) and `for_each_submit_rpc!` (`for_each_environment_method!`), preserving configuration reload reservations and legacy config rejection tests.
- [ ] **W03 — Reopened in [cleanup-plan3.md](cleanup-plan3.md#w03--give-startup-failures-a-real-reporting-path).** Renamed `worker_registration` (`connections_session`) in `ddad223ca`; the unused `execution_startup_failures` watch channel lacked a production sender and is tracked in `cleanup-plan3.md`.
- [x] **W04 — Verified (`ddad223ca`).** Renamed `worker_environment`, `worker_environment_context`, `ensure_worker_access`, `WorkerToolEnvironment`, `node_environment` and `refresh_node_inventory` (`AgentCoordinator::refresh_agent_inventory`, unused node ID removed) to local environment and authorization names.
- [x] **W05 — Verified (`ddad223ca`).** Renamed `reconcile_worker_events`, `refresh_worker_state` and `recover_worker_settlements` to `reconcile_execution_events`, `refresh_execution_state` and `recover_pending_settlements`.
- [x] **W06 — Verified (`ddad223ca`).** Renamed `WorkerPreviewRequest`, `WorkerPreviewResponse`, `WorkerDesktopOpen` and `PreviewWorker` to `PreviewResourceRequest`, `PreviewResourceResponse`, `DesktopSessionOpen` and `PreviewHost`.
- [x] **W07 — Verified (`ddad223ca`).** Replaced `NodeType::Managed` and `NodeType::Personal` with `RuntimePolicy::{SharedServer, PersonalDesktop}`, preserving authorization, shared-home ownership, OAuth callbacks and relay teardown behavior.
- [ ] **W08 — Reopened in [cleanup-plan3.md](cleanup-plan3.md#w08--remove-misleading-worker-terminology-from-build-and-runtime-assets).** Cleaned Rust, `talos-app`, `talos-e2e`, `scripts/` and `docs/` in `ddad223ca`; remaining `build/` docs/labels, `TALOS_WORKER_PACKAGING` and internal persisted identifiers are tracked in `cleanup-plan3.md`.

### 4. P2 — Complete the public contract change

- [ ] **D06 — Reopened in [cleanup-plan3.md](cleanup-plan3.md#d06--define-how-connections-opens-older-system-snapshots).**
  - **Verified at `c39dcb5da` (`32626754f`, `ea32b359c`).** Removed `CreateNodeRequest.endpoint` and `NodeInfo.endpoint` while preserving 400 `InvalidRequest` rejection (0 rows written); switched Desktop IPC contracts (`desktop/computerIdentity`, `desktop/computerEnroll`, `desktop/computer/{ready,failed}`, `DesktopComputer*`) and `NodeSystemInfo.runtimeVersion` with repeatable `just gen-app-protocol` and restart E2E verification (`09_app_server/desktop_recovery`, `18_computer_workspace/01_registration`, `22_workspace_resources/02_desktop_resources`).
  - **Reopened gap.** Read-only startup handling for previously stored `system_info` snapshots containing `workerVersion` is tracked and closed in [cleanup-plan3.md](cleanup-plan3.md#d06--define-how-connections-opens-older-system-snapshots).

| Contract change completed (`32626754f`) | New contract |
| --- | --- |
| `desktop/workerIdentity`, `desktop.workerIdentity()` | `desktop/computerIdentity`, `desktop.computerIdentity()` |
| `desktop/workerEnroll` | `desktop/computerEnroll` |
| `desktop/worker/ready`, `desktop/worker/failed` | `desktop/computer/ready`, `desktop/computer/failed` |
| `DesktopWorkerIdentityResponse`, `DesktopWorkerEnrollParams` | `DesktopComputerIdentityResponse`, `DesktopComputerEnrollParams` |
| `NodeSystemInfo.workerVersion` | `NodeSystemInfo.runtimeVersion` |
| `CreateNodeRequest.endpoint`, `NodeInfo.endpoint` | Both fields removed; non-null `endpoint` rejected with 400. |

### 5. P3 — Decide whether to persist the Session kind

- [x] **S03 — Verified (`32626754f`).** Removed `sessions.session_kind` from [0001_init.sql](../../conf/migrations/sqlite/0001_init.sql); `SqliteSessionStore` derives `SessionKind::Standard` on read (`session_kind_is_derived_as_standard_across_create_list_restart_and_fork`).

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
