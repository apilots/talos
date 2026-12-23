# Spec 056 follow-up cleanup plan

[Architecture decision](design.md) · [PR #343](https://github.com/apilots/talos/pull/343) · [Reviewed revision](https://github.com/apilots/talos/commit/1cda49755c544878fffb5c91ed869b2e0acf89a4)

This plan tracks 29 findings from the review of `1cda49755`. Identifiers and field names refer to that revision. For changes already in progress, verify the corresponding acceptance criteria before marking an item complete.

## Goals

- Give each Computer one local execution path. Keep Agent selection, authorization and Harness lifecycle management in the local runtime.
- Keep local business data usable across Connections enrollment, revocation and re-enrollment. Preserve account and Workspace isolation.
- Remove obsolete dispatch interfaces and DTOs. Give runtime objects, public methods and stored fields names that describe their current responsibilities.
- Simplify the single-node schema while preserving recovery, idempotency, history and cross-process safety.

## Implementation order

| Phase | Review items | Expected outcome |
| --- | --- | --- |
| 0 | D06, S05 | Address the two behavioral risks before merging PR #343. |
| 1 | D01–D04, D07 | Remove unused management contracts and exports. |
| 2 | C01–C06, D05 | Replace node selection with local execution and Agent availability checks. |
| 3 | W01–W08 | Rename internal symbols and separate product roles from deployment history. |
| 4 | Public contracts for W03, W07, W08 and D06 | Switch Desktop, SDK, Web, generated schemas and persisted snapshots together. |
| 5 | S01–S04 | Simplify Project and Session records and rename the timeline foreign key. |
| 6 | S06–S08 | Verify ownership and crash recovery before simplifying Agent and execution bindings. |

Keep behavior fixes, mechanical renames and schema changes independently reviewable. D05 depends on the local Agent inventory in Phase 2. D06 can reject invalid input immediately, with the public field removal following in Phase 4.

## Phase 0 — Protect credentials and local history

### D06 — Computer creation

At the reviewed revision, [Connections](../../talos-rs/crates/connections/talos-connections/src/directory.rs) trims the display name, stores a credential hash and returns a null endpoint. [The management client](../../talos-rs/crates/app/talos-base/src/computer_management.rs) compares the committed response with the raw request. A mismatch can hide the only copy of the credential after the Computer has been created.

- [ ] **D06** Reject unsupported non-null `CreateNodeRequest.endpoint` values before writing. Apply the same display-name normalization before submission and response validation. Preserve owner, identity and credential-expiry checks. Retire the obsolete endpoint fields during the public contract change.

**Acceptance.** Exercise direct Connections HTTP and the management client. An unsupported endpoint creates no row. A name with surrounding spaces creates one Computer with the normalized name and delivers the credential once. A conflicting name creates no additional row. A mismatched owner never receives a credential.

### S05 — Registration removal

At the reviewed revision, local removal captures row ID bounds and reassigns existing Sessions and Projects to the revoked Computer ID. The local execution path can subsequently reject those records.

- [ ] **S05** Remove the business-record reassignment, `agent_nodes.session_limit`, `project_limit` and the `-1` completion marker. Keep revocation authoritative in [Connections](../../conf/migrations/connections/0001_init.sql). Prevent stale credentials or cached directory responses from restoring access.

**Acceptance.** Create a Project, a Session with history and a Workspace file. Revoke the registration, repeat removal, restart and enroll under a new Computer ID. The authorized local user can still list and open the Project, read history, continue the Session and read the file. A different account gains no access. Old credentials and leases remain invalid. Repeat with a crash during removal and with records created after removal.

## Phase 1 — Remove obsolete management DTOs

Review [shared Computer types](../../talos-rs/crates/common/types/src/node.rs), [protocol exports](../../talos-rs/crates/gateway/app-protocol/src/schema.rs) and the [management interface](../../talos-rs/crates/orchestration/service/src/node/computer_management.rs).

- [ ] **D01** Delete the unused `WorkerEnrollmentResponse`.
- [ ] **D02** Remove `NodePage` and its generated exports. Keep `ComputerListResponse` with pagination and total count.
- [ ] **D03** Remove `ListNodesRequest` and use `ComputerListRequest` for public listing. Preserve the Store's internal query types where used.
- [ ] **D04** Remove `UpdateNodeRequest`, `NodeAccess::update_node`, `ComputerManagement::update` and their implementations. Keep rename and status changes as independent operations.
- [ ] **D07** Remove redundant Computer management re-exports from `agent-protocol`. Import shared management types from `talos-types`.

**Acceptance.** Search Rust, schema exports, generated clients and test doubles for each removed symbol. Verify listing, reading, creation, rename, status changes, credential rotation and deletion. Renaming a Computer leaves its status unchanged, and changing status preserves its name.

## Phase 2 — Simplify local coordination

The [Coordinator](../../talos-rs/crates/orchestration/service/src/coordinator/coordinator.rs) still needs to validate Session, Agent and Workspace bindings. Keep the execution interface available for test doubles. The [registry](../../talos-rs/crates/orchestration/service/src/coordinator/registry.rs) can represent one local runtime directly.

- [ ] **C01** Replace the map of `WorkerRegistration` entries with one local Harness factory, environment and set of available Agent IDs.
- [ ] **C02** Supply these dependencies during runtime assembly. Remove dynamic node registration, `nodes_for_agent()` and candidate sorting.
- [ ] **C03** Replace `select_execution_node()` with local eligibility checks. Reject foreign targets. Honor disabled and unavailable states and validate existing Session bindings.
- [ ] **C04** Refresh the available Agent IDs from the local inventory after definition changes. Preserve routing policy and the distinction between new selection and an existing binding.
- [ ] **C05** Run [Profile retention](../../talos-rs/crates/orchestration/service/src/profile/retention.rs) on the enabled local runtime without paging through the Computer directory. Preserve batch limits and pause controls.
- [ ] **C06** Remove unused `_worker` arguments and forwarding from [ProjectService](../../talos-rs/crates/orchestration/service/src/project/service.rs). Keep authorization and directory validation at the access boundary.
- [ ] **D05** Retire the single-field `Deployment` DTO and `update_deployments()` once C04 supplies the local inventory.

**Acceptance.** A standalone Server starts without Connections. Agent changes affect new Sessions without redirecting existing ones. Missing routes, wrong users, mismatched Agents, disabled execution and foreign targets fail predictably. Project directory and ownership checks still run. Profile retention performs no remote directory scan.

## Phase 3 — Rename internal runtime concepts

The following names are proposed mappings. Choose the name that matches the actual responsibility at each call site. Start with [application assembly](../../talos-rs/crates/app/talos-base/src/application_runtime.rs) and [Turn completion](../../talos-rs/crates/orchestration/service/src/turn/service/completion.rs).

| Item | Reviewed names | Proposed change |
| --- | --- | --- |
| W01 | `worker`, `build_worker` | Use `execution_runtime`, `build_execution_runtime` for local execution. |
| W02 | `worker_rpc`, `for_each_submit_rpc!` | Use `execution_host`, `for_each_environment_method!`. Preserve configuration reload and reservation behavior. |
| W03 | `worker_registration`, `worker_failures` | Use `connections_session` for enrollment. Distinguish connection failures from execution startup failures. |
| W04 | `worker_environment`, `worker_environment_context`, `ensure_worker_access` | Use `local_environment`, `environment_context`, `ensure_execution_access`. |
| W05 | `reconcile_worker_events`, `refresh_worker_state`, `recover_worker_settlements` | Use `reconcile_execution_events`, `refresh_execution_state`, `recover_pending_settlements`. |
| W06 | `WorkerPreviewRequest`, `WorkerPreviewResponse`, `WorkerDesktopOpen`, `PreviewWorker` | Use `PreviewResourceRequest`, `PreviewResourceResponse`, `DesktopOpenParams`, `PreviewSession`. |
| W07 | `NodeType::Managed`, `NodeType::Personal` | Express Server and personal runtime policy explicitly. Reuse the product mode where it captures the same distinction. |
| W08 | Diagnostics, comments, test fixtures and UI copy | Refer to the Computer, runtime, execution or Connections component responsible for the operation. |

**Acceptance.** Verify Server and personal runtime authorization, shared-home ownership, OAuth callbacks, preview and desktop access. Review remaining Worker references individually. Preserve generic background workers, legacy lock and database detection, and historical specifications.

## Phase 4 — Switch public contracts

Coordinate the [method manifest](../../talos-rs/crates/gateway/app-protocol/src/manifest.rs), [notifications](../../talos-rs/crates/gateway/app-protocol/src/notifications.rs), [Desktop IPC guard](../../talos-app/desktop/src/ipc-guard.ts), SDK, Web, translations and E2E drivers.

| Reviewed contract | Proposed replacement |
| --- | --- |
| `desktop/workerIdentity`, `desktop.workerIdentity()` | `desktop/computerIdentity`, `desktop.computerIdentity()` |
| `desktop/workerEnroll` | `desktop/computerEnroll` |
| `desktop/worker/ready`, `desktop/worker/failed` | `desktop/computer/ready`, `desktop/computer/failed` |
| `DesktopWorkerIdentityResponse`, `DesktopWorkerEnrollParams` | `DesktopComputerIdentityResponse`, `DesktopComputerEnrollParams` |
| `NodeSystemInfo.workerVersion` | `NodeSystemInfo.runtimeVersion` |
| `CreateNodeRequest.endpoint`, `NodeInfo.endpoint` | Remove the retired direct-connection fields. |

Review serialized role values affected by W07. Define how supported clients and stored `system_info` snapshots transition before changing their format. Regenerate protocol artifacts from their sources.

**Acceptance.** Desktop identity and enrollment work through IPC and the SDK. Ready and failure notifications reach their consumers. Computer details show the runtime version after restart. Supported snapshots remain readable. Unsupported endpoint input cannot bypass D06 validation after the field is removed. Generated schemas and clients agree with the manifest.

## Phases 5 and 6 — Simplify persistence

Apply the [Spec 056 storage policy](design.md#local-storage-and-breaking-schema-reset) to the [single-node schema](../../conf/migrations/sqlite/0001_init.sql). Edit the initial migration only within the approved breaking reset. For an already released schema that must remain readable, use a versioned migration and verify upgrades without changing an applied SQLx checksum.

### Phase 5 — Records and timeline

- [ ] **S01** Remove unused Project states `pending` and `retiring`. Drop `projects.state` and its filters once every supported write produces an active Project.
- [ ] **S02** Check for placeholder Projects before requiring `name` and `directory`. Preserve per-owner directory uniqueness and atomic Project deletion versus file attachment.
- [ ] **S03** Evaluate deriving `SessionKind::Standard` on read while it is the only supported kind. Keep the public Session representation stable.
- [ ] **S04** Rename `timeline.worker_offset` to `execution_event_offset` across the foreign key, indexes, trigger, queries and internal cursor fields. Preserve the independent public `event_seq`.

**Acceptance.** Check Project CRUD, duplicate directories, file attachment races and Session serialization. Verify timeline replay with mixed execution events and notices, pagination, Clear, Fork and restart. Fresh public timeline sequences start at or above `2^50` and stay independent of execution offsets.

### Phase 6 — Ownership and recovery

- [ ] **S06** Evaluate removing `agents.pending`, its partial indexes and claim reconciliation only after proving that definition files and SQLite stay consistent across failures. Retain reservations if they still protect concurrent writes.
- [ ] **S07** After S05, remove `sessions.execution_node_id` and `projects.execution_node_id` only where ownership and target checks are enforced independently. Preserve selected-Computer routing at the product boundary.
- [ ] **S08** Simplify `agents.node_id` and composite indexes once the local database defines the Computer scope. Preserve case-insensitive name uniqueness and user isolation.

**Acceptance.** Race same-name Agent creation and rename from Desktop and CLI sharing one home. Interrupt writes between definition and metadata updates, restart and retry. Verify no duplicate names, leaked reservations or cross-user access. Retiring an Agent leaves its history readable. Record the evidence for any state retained after evaluation.

## Final verification

- [ ] Preserve Session visibility, execution bindings and Clear generations represented by `registered`, `binding_json` and `generation` in the reviewed schema, or verify equivalent behavior in their replacements.
- [ ] Verify delivery and settlement recovery across restarts. Exercise `delivered_offset`, `usage_pending` and `automation_pending` so replay neither loses nor duplicates effects.
- [ ] Verify fresh initialization, idempotent restart, shared-home locking and byte-identical rejection of incompatible legacy databases. Connections retains effective revocation protection and stores no business records.
- [ ] Run `just test -p <package>` for affected packages, including `talos-base`, `talos-service`, `talos-store`, `talos-connections` and `talos-app-protocol`, with a separate `TALOS_HOME`.
- [ ] Run `just gen-app-protocol` after protocol edits. Check that regeneration is repeatable and run `pnpm --dir talos-app check:repo`.
- [ ] Run the affected multi-Computer E2E scenarios for enrollment, revocation, routing, remote access and local history. Record skipped checks and missing prerequisites alongside the results.
