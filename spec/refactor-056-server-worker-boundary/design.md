# Server layers and Worker data ownership

Status: draft

[Issue #335](https://github.com/apilots/talos/issues/335) · [Registry](../REGISTRY.md) · [Baseline 5d946b617](https://github.com/apilots/talos/commit/5d946b617)

## Decision and scope

Server authenticates the caller, checks resource ownership and finds the selected Computer. The owning Worker supplies **all Project, Agent and Session details** and commits every execution decision. Server keeps narrow indexes for authorization, routing and uniqueness, plus its own lifecycle records. This replaces the optional Server detail and history projections discussed in #335. Keep the business requirement in the issue and technical decisions here.

Turn execution already runs on Worker. Today the Server can still reject commands from a stale active Turn, compensate a Worker configuration change after a failed catalog write and initiate recovery when event delivery fails. Deliver the complete split in one PR against main under #335, with ordered commits and no sub-issues. Reuse the business code and tests following [Worker ownership](../refactor-053-worker-ownership/design.md) and preserve [selected Computer semantics](../refactor-054-selected-computer/design.md).

A new Agent capability belongs in Worker by default. Server changes only when the capability requires a public adapter or a control-plane decision. A server-only deployment must handle every supported request through the same Gateway without a local Agent Harness or direct access to a Worker database.

## Implementation constraints

**Most changes must be direct moves and deletions. The complete PR must substantially reduce handwritten production code across Server and Worker combined.**

- Move existing functions, domain types, storage operations, tests and fixtures directly to their owner wherever possible. Extract only the relevant operations from mixed modules. Keep moves recognizable by separating mechanical relocation from behavior changes. Adapt imports, dependencies and callers in place. Do not rewrite working logic at the destination.
- Keep one implementation per operation. Where both sides already implement it, retain the authoritative path and delete the duplicate. Remove redundant checks, writers, callbacks, conversions, registrations and dead callers in the same PR. Preserve authorization, isolation, freshness, idempotency and recovery guarantees.
- Introduce no new abstraction layer. The four layers below group existing responsibilities. Do not add forwarding traits, facade chains, mirrored DTOs, parallel APIs or generic infrastructure for future features. Embedded and remote callers share the same business methods.
- Limit additions to concrete gaps in the current contract, necessary integration or migration code and missing regression coverage. Reuse existing interfaces first. Keep upgrade-only compatibility code bounded by an explicit removal condition. Never maintain two live implementations.
- Move behavioral tests with their code and retain their assertions. Consolidate duplicate cases and remove tests tied solely to deleted plumbing. Extend existing suites for uncovered behavior instead of recreating them for each deployment mode.

## Four logical layers

| Layer | Owns | Boundary |
| --- | --- | --- |
| Gateway | HTTP/SSE, JSON-RPC over stdio, typed in-process calls, authentication adapters, input validation, error and stream encoding | Establish the caller and requested Computer. Keep transport-specific code here. |
| Service | Account, Computer and Catalog | Authorize the operation and scope. Handle Server-owned operations directly. Delegate resource operations using the authorized target. |
| Routing | Canonical Computer resolution, current connection lookup and dispatch | Check the authorized binding against the selected Computer and live lease. Resolve the destination once. Never search another Computer or fall back to embedded. |
| Infrastructure | Server stores, authenticated Worker transports, embedded library bindings, managed runtimes and Relay integration | Provide persistence and connectivity. Keep live connections in memory. |

These are responsibility boundaries. Account operations can use Store directly. Streaming responses can flow back to Gateway without buffering in Service. The host assembles dependencies. Keep a shared dispatch path for Worker operations and avoid a new Server service, DTO family or protocol for each Worker capability.

### Hosts and clients

Keep the [SDK capability contract](../../docs/architecture/CLIENT_ARCHITECTURE.md). Clients select transports. Entrypoints assemble adapters and runtime dependencies without adding a business layer above Gateway.

| Client | Entry path | Host responsibilities |
| --- | --- | --- |
| Web and Desktop cloud requests | TalosClient → HTTP/SSE → `talos-server` | Serve HTTP and Web UI, authenticate, authorize and route. Support deployment without an embedded Worker. |
| Desktop local | AppServerClient → typed IPC → JSON-RPC stdio → `app-server` | Keep the bundled process, native host bridge, registration and local Worker. Keep credentials outside the renderer. Protocol tests and Rust clients can reuse this adapter. |
| TUI and command mode | EmbeddedServerClient → typed Gateway in process | Compose the local runtime and Worker. No HTTP loopback, child App Server, Desktop lease takeover or Computer publication. |
| Standalone Worker | `talos-worker` → authenticated Worker APIs | Host the same Agent, Manager and Metrics implementations as embedded execution. No client Gateway dependency for local Agent decisions. |

For a remote personal Computer, the authenticated entry resolves and authorizes the target before forwarding the request through **Talos Relay Server** to the destination host's Gateway. The destination checks the delegated identity and resource scope before calling its Worker. Preserve streaming, preview restrictions, cancellation, backpressure and lease revocation. Managed Workers use authenticated Worker transport directly.

[Talos Relay Server](../../talos-rs/crates/gateway/relay-server/README.md) is the existing independent `talos-relay-server` crate, optionally [assembled by Talos Server](../../talos-rs/crates/app/talos-base/src/server_product_routing.rs). It provides shared transport across features. The current remote Computer path is one use of that transport. Keep its existing wire paths and transient delivery semantics. It owns no resource database, execution queue or separate identity registry.

### One Worker contract

Embedded and remote describe transport, never a kind of Project, Agent or Session. Use the same typed Worker operations, validation, persistence, concurrency rules and business errors in both deployments. In-process calls omit the network hop. Host startup, authenticated connection setup and transport failure handling may differ.

The Server authenticates, authorizes, routes and maintains bindings. Each module owns its business tables. Use the owner's API even when both roles share `data/talos.db`. Runtime code must not probe another module's schema or read or mutate its rows. Upgrade alone imports the legacy Worker file catalog, verifies the transfer and removes obsolete artifacts. Keep file contents and Session JSONL in place.

- Reconcile pending Project bindings against the owning Worker after an interrupted create. Recover committed imports without duplication. Keep uncertain bindings while offline and fence late imports before releasing a missing binding.
- Check Session mappings on the Server. Serialize file attachment and Project retirement on the Worker so either the attachment blocks retirement or retirement rejects the attachment. Restore access on a definitive refusal. Treat timeouts, disconnection and interrupted calls as unknown outcomes. Keep the Server binding visible and show the failure in the client. A refresh must preserve a user-initiated retry even if Worker details are already gone. Reads never retry a deletion. Remove a binding only when the authorized owning Worker acknowledges deletion or confirms that the resource is already absent. An unreachable Worker does not confirm absence. Concurrent deletes must not let a stale refusal undo a successful deletion. Permanently revoked Computers retain their separate binding-only cleanup path.
- Removing an Agent shuts down its provider and leaves historical Sessions intact. The owning Worker can enumerate the saved child tree and retire those Sessions without recreating the Agent. Check the saved binding, account, idle cursor, pending settlements and workspace lock. Keep the normal provider cleanup path for deployed Agents. Retain Server mappings until the entire tree is acknowledged, including retries after a lost reply.
- Exercise both transports with the same ownership, conflict and recovery expectations, including lost replies and restart.

### Computer ownership and settings

An authenticated owner can use and configure their Computer without a Server Admin role. Apply the same account and Computer checks to settings, Agent and provider management, projects, workspaces, files, sessions and Computer-local automation. A Personal Computer reached from another client still requires its authenticated Relay route. Keep administrative checks for Server-wide deployment and runtime settings, management-host provisioning and Server-owned embedded resources. An account's directory privileges do not grant execution rights on another user's Computer.

The selected Worker owns `sessionMessageSendPolicy`. This supersedes the product-level policy in [Spec 046](../refactor-046-worker-session-execution/design.md). Route `config/get` and `config/update` like model settings, including for an embedded Worker. Use its existing `agent.message_queue.default_send_policy` in `talos.yaml`. Saving during a Turn requires no runtime reload. Server keeps no policy store, copy or fallback for missing or offline Computers.

Web and Desktop show Queue and Steer in General settings. Share the existing account- and Computer-scoped cache with the composer. Follow-ups use the Session's bound Computer. Queue waits for a subsequent Turn. Steer sends direct input to a running Turn that supports it. Preserve queuing when policy or dynamic input is unavailable. Surface genuine configuration errors.

## Server persistence contract

| Service | Durable data | Excluded |
| --- | --- | --- |
| Account | Users, credential verifiers, tokens, roles, access grants and account preferences | Agent configuration and Worker provider secrets |
| Computer | Ownership, registration and system snapshot, heartbeat and health, trust, lease and revocation records, managed instance lifecycle, wake hints and retirement progress | Live sockets, Agent state and per-Session schedules |
| Catalog | Authorized resource mappings and Agent name claims | Display names, avatars, titles, pins, paths, settings, model selection, activity summaries and history |
| Profile | Authorize and route the selected Computer | All usage, counters, attribution and deduplication |

### Control-plane indexes and Worker reads

Computer registration and health belong to the control plane. For Project, Agent and Session data, allow a durable field only when a specific Server operation needs it independently of serving resource details. A list, search result, preview or offline fallback is a detail read too. Build the following indexes from authenticated bindings. A scoped ID alone never grants access. Derive scope from existing relationships where possible.

| Resource or index | Minimum Server data and consumer | Read through Worker API |
| --- | --- | --- |
| `projects` | Owner, Computer and Project IDs for access and placement | Name, directory, Git, workspace and timestamps. Move the [per-owner directory constraint](../../conf/migrations/sqlite/202610110002_project_node_affinity.sql) to the selected Worker before removing the path. |
| `agent_bindings` | Owner-scoped (Computer, Agent) reference, name claim and fixed conversation Session ID when present. Keep the system classification only where required for authorization or naming. | Display name, enabled state, provider, availability, avatar, model preference, activity and definition or metadata revisions. Worker enforces optimistic edits. |
| `sessions` | Owner, Computer, Session, Agent and optional Project IDs. Preserve managed conversation and child access rules below. | Titles, pins, paths, environment, model, permissions, activity, counters, workspace contents, full child tree, Fork history and execution state. |
| `agent_nodes` and managed instances | Registration, `system_info`, last heartbeat and health, canonical alias, ownership, routing mode, lease, managed instance generation, lifecycle and fixed conversation ID. | No additional call for registered system information. |
| `managed_workers.wake_session_id` and `wake_due_at` | One earliest Worker-published wake hint on the managed instance. Use its existing lifecycle and generation checks. | Goals, Loops, prompts, deadlines per job, progress, retry state and scheduling decisions. |
| Profile | No Server usage data | Each Computer records and exposes its own history, daily totals and model breakdown. Cross-Computer aggregation is future work. |

**Computer information.** Serve authorized Computer list and detail reads from the last [registered system snapshot](../../talos-rs/crates/common/types/src/node.rs), including OS, hardware, hostname, network interfaces and runtime version. The [registration client](../../talos-rs/crates/app/talos-worker/src/ingress/runner.rs) sends the snapshot on registration when available. The [node store](../../talos-rs/crates/orchestration/store/src/node/store.rs) replaces it on a new report and retains the previous value when omitted. If no snapshot exists, leave the field absent. Embedded hosts can use their existing in-process snapshot. No per-read remote call is needed.

The [heartbeat contract](../../talos-rs/crates/common/agent-protocol/src/node.rs) carries health only. Heartbeats update health and last contact. They do not refresh the hardware snapshot. Keep the last reported snapshot available offline and determine availability independently from the current lease and heartbeat. Never use heartbeat time as the snapshot collection time.

**Fixed conversations.** A Personal Agent's Worker assigns its conversation ID. The Server control plane assigns the [managed Talo conversation](../../talos-rs/crates/orchestration/control-plane/src/managed_worker.rs). Preserve both bindings before the first Session row exists. Resolve managed access from that binding. Reject attempts to substitute another Session, Computer or Project. Ordinary Sessions continue to support their own Project binding.

**Child visibility.** Preserve [the existing access checks](../../talos-rs/crates/orchestration/service/src/access/service.rs). For directly addressable children, retain a child-to-root Session reference for authorization. Resolve both records under the same authorized Computer and check visibility on each. Only history and timeline reads may observe a child directly. Preserve managed access checks and the remote visibility restriction on legacy Sessions throughout migration. Worker verifies the actual root and workspace match before returning data. Missing or conflicting bindings fail closed. Keep parent Turns, paths, tree structure and child execution on Worker.

**Managed wake-up.** The [current wake path](../../talos-rs/crates/orchestration/service/src/automation/goal_loop/facade.rs) depends on due times even while a Worker is asleep. Accept replacement or clearing of the hint only from the current authorized instance. Persist its latest hint before allowing idle sleep. On a due hint, recheck ownership, instance generation and desired state. Wake only an eligible sleeping instance. Worker decides which jobs are due and publishes the next hint. A stale hint cannot run a Turn or restart a stopped or retired instance.

**Binding updates.** Accept changes from the authenticated owner under its current registration or the authorized local binding for embedded execution. Local-only TUI operations require no remote registration. Use a binding revision or ordered inventory checkpoint to reject outdated updates. Retain minimal tombstones until replay can no longer resurrect a deleted binding. Missing rows in an incomplete page or interrupted inventory do not prove deletion. For [Computer retirement](../../talos-rs/crates/orchestration/store/src/session/store/local_registration.rs), retain the affected IDs and lifecycle progress. Replace the active-Turn join with Worker admission fencing and cleanup confirmation before releasing a live binding. Preserve explicit permanent removal policy for unreachable machines.

### Preventing detail replicas

- Reduce [Agent inventory](../../talos-rs/crates/common/agent-protocol/src/agent_publication.rs) to the binding and claim fields above at ingestion. Never persist the observation object. Allow only scoped IDs, operation identity and required ordering or deletion markers in repair receipts. Edits to avatars, titles, pins or model preferences require no Catalog write. Agent renames change the name claim.
- Remove event projections, position indexes, active Turn indexes, rebuild state and command revisions. Stream Worker facts without retaining a Server copy. Resume from Worker-owned cursors.
- Server uses bounded buffers for the current request or subscription. Release detail data when delivery ends. Do not retain it in a process-wide cache. Keep details out of durable caches, indexes, request logs, diagnostics, change journals, sync snapshots and retry queues. Audit legacy `resource_revisions.changes_json`, `sync_*` and file catalogs before removal. Apply this boundary to embedded hosts too. Worker files, journals and databases remain Worker-owned even on a shared host.

### Worker API coverage before cutover

Reuse the [Agent, Manager and Metrics boundaries](../refactor-049-worker-business-modules/design.md). The current [Harness contract](../../talos-rs/crates/common/agent-pb/proto/harness.proto) supports event, payload and execution-state reads. Those methods alone cannot replace the Project and Session stores or the Agent catalog joins.

- Provide authorized list, search, detail and mutation operations for Projects, Agents and Sessions through typed embedded calls and matching authenticated remote methods. Include user-scoped presentation fields and revision conflicts. Pass the verified actor and scoped references. Resolve the [execution context](../../talos-rs/crates/common/agent-protocol/src/context.rs) on Worker without rebuilding it from Server settings. Gate unsupported peers before switching off old readers.
- Serve history, notices, trajectory data and subscriptions from Worker. Today's [history pagination](../../talos-rs/crates/orchestration/service/src/history/service.rs) uses product event sequences. Preserve sort order, high-water marks, generation boundaries and stream resume semantics. Transfer required legacy cursor translations to Worker before retiring the Server event map. Never reinterpret a product sequence as a Worker offset. Use the existing expired-cursor response for invalidated positions.
- The owning Worker runs parent/child Subagents through the Harness and Agent Kernel. The kernel owns Session, Turn and execution context. Worker [resource bindings](../../talos-rs/crates/app/talos-worker/src/resource_binding.rs) supply the [tool runtime](../../talos-rs/crates/app/talos-worker/src/resource_tools.rs) for capability discovery, selection and dispatch. Embedded and remote Workers use the same boundary. Server can authorize and relay tool requests but cannot select or invoke a tool locally.
- Swarm teams and boards, Agent Work delegation and shared memory are planned Worker capabilities. They must reuse the same kernel and tool runtime. This PR does not implement those features or cross-node execution.

### Agent name uniqueness

Server Catalog enforces the [existing ownership domain](../feat-064-personal-agents/design.md). A registered owner's Computers share one namespace. An ownerless Computer has its own. For all non-retired, non-system Agents, including disabled Agents, store the mapping `(ownership domain, name_key) → (computer_id, agent_id)`. Preserve the [current normalization and reservation rules](../../talos-rs/crates/orchestration/store/src/personal_agent/names.rs) using trimmed input and SQLite `lower()`. The key can contain readable text. Use it only for uniqueness. Fetch the display name and definition through Worker APIs.

1. Authorize the target and atomically check committed mappings and pending claims before reserving a name for creation or rename. A different Agent holding the key causes a local conflict. A retry for the same Agent can reuse the claim. No other Computer needs to be online or queried.
2. Dispatch the mutation to the owning Worker. Keep the old name during rename until confirmation. Commit the new mapping and release the old key together. Release a newly acquired claim on confirmed rejection. Release a committed key on confirmed removal or retirement.
3. On an unknown outcome, retain the claim across Server restart and reconcile using the target's authenticated inventory and registration lifecycle. Offline Agents keep their names. Backfill and verify committed keys and pending reservations before dropping legacy observations. Never silently overwrite a conflicting binding during import or ownership changes.

## Execution ownership

| Operation | Server | Owning Worker |
| --- | --- | --- |
| Start, Retry, Steer, approval and resume | Authenticate, validate request shape, authorize scope and route the caller key. | Check the active Turn, retry source, pending action and binding in the same admission boundary as the journal write. |
| Configure Session | Forward the requested change and return the result. | Resolve Provider, model, working directory and policy. Validate the expected revision and commit the effective binding used by queued work. |
| Cancel and recover | Return the confirmed outcome or explicit unavailability. | Persist cancellation intent, interrupt, confirm cleanup and recover after restart. Missing execution or transport failure alone cannot confirm cancellation. |
| Clear, Fork and retire | Check access and apply only changed identity mappings. | Check idleness and pending settlement, commit generation or Fork cutoff, perform workspace effects and retain the mutation receipt. |
| Queue, Subagents, Goal, Loop, Dream Memory, compaction and titles | Relay authorized requests and wake eligible Computers. | Own eligibility, scheduling, execution, progress, retries, queue advancement and recovery. |

A missing or stale Server execution projection must never block an authorized command. A missing authorization binding still requires verified reconciliation before access. Server may wait for delivery, but no observer, projection write or product settlement can grant admission or decide a terminal state.

## Request and failure semantics

**Managed Talo interaction.** Every authorized user operation against an idle-sleeping Talo waits for the owning Worker to register before accessing its data. This includes the first message from the Talo entry point, follow-up messages, opening an existing conversation by URL, desktop, automation, queue, preview and maintenance operations. Resolve the actual binding and validate input and ownership first. A repeated submission can wake the Worker. Return the original admission without executing twice. Concurrent requests share the same Wake. Hand off the node admission permit before acquiring the same gate exclusively. Manual stop requires an explicit Start. Passive discovery, prefetch, reconnect and polling must never invoke an interactive endpoint to wake a Worker.

**Retry.** A failed Turn on a managed Computer can authorize a later Wake. The failure stream carries an optional `retryWakeToken` bound to the registered Computer credential, Session and original user message after verifying the latest failure on Worker. The five-minute grant lives only on that Server instance. The first authorized use narrows the remaining wake permission to that client request and input. Later activity cancels unused permissions. Clear, expiry or Server restart revokes all permission for the affected scope. Only Worker can distinguish a replay from a new admission. Worker owns the checkpoint. The client returns it on Retry. An invalid or missing grant cannot start sleeping compute. While online, the Worker can validate an opaque message ID directly. Credential rotation or Clear invalidates prior grants. Reopen the Session to retry online when a grant is unavailable. The Worker always makes the final decision. Never persist grants, message indexes or terminal outcomes on Server.

1. **Detail or list.** Authorize the owner, Computer and resource scope before dispatch. Worker filters, sorts and pages within that scope. Stream details and history from the owner. An unavailable owner yields an explicit unavailable result. A mapping can identify an offline resource but cannot supply a name or last known state. Offline does not mean deleted.
2. **All Computers.** Preserve the [Agent list ordering and filters](../../talos-rs/crates/orchestration/store/src/personal_agent/catalog.rs). Resolve authorized eligible Computers once per page, deduplicate local aliases and apply the same search and cursor boundary on each target. Merge bounded pages by activity descending, then Computer ID and Agent ID ascending. Use creation time when conversation activity is missing. Return the cursor of the last emitted row when another row exists. Discard unconsumed rows at request completion. The [current response](../../talos-rs/crates/common/types/src/personal_agent.rs) cannot express partial results. If a required source is unavailable, return an availability error without advancing the cursor. The same availability rule applies to unscoped Project and Session lists, whose responses also lack partial-result metadata. An explicit Computer filter or the authenticated selected Computer isolates the request from unrelated offline Computers.
3. **Command identity.** A client retries a lost response with the original request identifier. Worker owns admission, conflict detection, execution and replay for both `turn_submission` and `turn_input`. Check the fingerprint before changing settings or workspaces. A matching replay returns the same IDs, even after restart. Reject changed payloads and pre-Clear keys. Server never reserves a command, stores a receipt or decides whether it executed.
4. **Side effects.** For first send, creation, Fork and deletion, persist the operation identity before external effects. Tie Git placement and workspace changes to that identity. Recover interrupted effects from the existing operation before retrying. Commit the mutation and its stable result together on Worker. If the response or mapping write is lost, reconcile the original IDs from that Worker. Never roll back a committed Worker configuration on a Server write failure. Clear preserves the Session mapping.
5. **Observation and usage.** A lost observer after commit cannot cancel or restart execution. Handle lease revocation separately. Resume from Worker cursors. Retain unacknowledged usage independently of cleared history. Replaying delivery cannot advance a queue or settle a Turn again.

## Target layout and migration

Use domain names inside each service. Omit redundant `worker_` and `Worker` prefixes from internal tables, indexes, modules and types. Retire obsolete event projection tables and their cursors without introducing renamed copies. Migrate surviving names and their references together in forward migrations. Keep published migration files, public protocol names and binary identities stable.

The following tree describes ownership under `talos-rs/crates`. Keep binaries in `bin` and clients in `apps`. Move implementations with their callers and tests. Physical crate renames can follow the ownership changes.

```text
gateway/
  core/  http/  app-protocol/  app-server/  sdk/  relay-server/
server/
  service/
    account/  computer/  catalog/{project,agent,session}/
  routing/
    resolver/  registry/  dispatch/
  control-plane/
  store/
worker/
  agent/  manager/  metrics/  execution/  automation/  store/
```

Reuse [Gateway](../../talos-rs/crates/gateway/core/src/lib.rs) across adapters. Keep host startup and shutdown in application composition. Keep [control-plane](../../talos-rs/crates/orchestration/control-plane/src/lib.rs) responsible for Computer lifecycle. Extract connection lookup and dispatch from the current coordinator. The existing [channel binding router](../../talos-rs/crates/orchestration/router/src/router_trait.rs) resolves different identities and cannot stand in for Computer routing.

### Cutover within the PR

1. **Reuse existing contracts.** Map each operation to its current implementation and tests. Extend existing Worker APIs only for verified gaps before switching callers. Exercise embedded and remote paths. Reject an incompatible peer before a mutation begins. Preserve published migration checksums and use forward migrations.
2. **Move execution decisions.** Trace [first send](../../talos-rs/crates/orchestration/service/src/service/facade.rs), [permit consumption](../../talos-rs/crates/orchestration/service/src/turn/agent_execution/execution_task.rs), [input delivery](../../talos-rs/crates/orchestration/service/src/turn/agent_execution/timeline_writer.rs) and [interrupt](../../talos-rs/crates/orchestration/service/src/turn/service/interrupt.rs). Reconcile outstanding command keys and receipts before retiring Server deduplication. Verify lost replies and independent restarts.
3. **Transfer each binding once.** Backfill control mappings and name claims. Quiesce legacy writes for the affected scope, drain in-flight changes and import missing details into its authorized Worker. Include child trees, Goals, Loops, Dream progress and legacy history. Record a durable import receipt on Worker and verify it before switching reads. Preserve newer Worker facts. Resume interrupted transfers from receipts. Isolate pending legacy data for migration only. A disconnected owner blocks only its affected scope and never authorizes deletion, reassignment or stale reads.
4. **Switch reads and delivery.** Use Worker reads for [history delivery](../../talos-rs/crates/orchestration/service/src/turn/agent_execution/delivery.rs) and [Agent catalog joins](../../talos-rs/crates/orchestration/store/src/personal_agent/catalog.rs). Verify legacy cursor translation, outstanding usage delivery and mapping repair. Retrying after a crash must converge on one writer.
5. **Remove redundant paths.** Purge confirmed legacy copies. Remove unused writers, callbacks, mirrors and tests of retired plumbing while preserving behavioral regression tests. Drop shared legacy tables only when every affected binding has migrated. In the PR, identify the replacement owner, removed path and verification for each responsibility. Treat every compatibility reader, staging table and dual-format branch as temporary. Complete the transfer for all bindings and remove these paths before declaring the refactor complete. The final runtime has one format and no compatibility fallback.

## Server cleanup checklist for PR #343

A fresh standalone Server has exactly six application tables. Exclude SQLite and SQLx metadata, co-located Worker catalogs and incomplete upgrade handoffs. Keep historical migrations immutable. Never move a projection to another table, packed field or cache.

| Table | Required fields and constraints |
| --- | --- |
| `agent_nodes` | `node_id`, `owner_user_id`, `display_name`, `mode`, `endpoint`, `status`, `health`, credential and lease hashes and expiry, `last_heartbeat_at`, `system_info`, `created_at`, `updated_at`, `product_owner`. Retain only revocation, managed retry identity and local retirement bounds after deletion. Clear credentials, release names and slots and reject registration resurrection. |
| `managed_workers` | `instance_id`, `node_id`, `short_id`, `image`, `revision`, `generation`, `desired`, `operation`, `step`, `home_ready`, `last_activity_at`, `operation_at`, `error`, `conversation_session_id`, `wake_session_id`, `wake_due_at`. Keep `owner_user_id` for the unique account slot unless another atomic constraint enforces one instance per owner. |
| `management_host_identity` | `singleton`, `host_id`. Native job controls belong to the scheduler running each callback. Preserve pause across restarts. |
| `projects` | `project_id`, `user_id`, `execution_node_id`, `id` for ordering and retirement. Retain `state` for create and delete reconciliation. |
| `agent_bindings` | `node_id`, `agent_id`, `conversation_session_id`, `name_key`, `system`, `created_at` for pagination. Retain retirement and pending claims to fence late publications, protect both names during rename and serialize account-wide uniqueness. |
| `sessions` | `session_key`, `user_id`, `execution_node_id`, `agent_id`, `project_id`, `workspace_id`, `workspace_user_id`, `tree_root_session_id`, `session_kind`. Preserve `id` and `created_at` for retirement and pagination, `read_only` for replicas, `source_type` and `source_provider` until separate Channel removal. |

- Remove `computer_deletions` and `agent_name_reservations` as independent tables. Verify retries after restart, cross-account isolation, immediate slot reuse and stale cache refresh.
- Remove `history_generation`, `fork_copied_through` and `delivered_offset` from Server. Move recovery, Clear isolation, Fork attribution and delivery progress to Worker. Test stale Retry without Wake and interrupted cleanup.
- Delete `agent_command_idempotency` and all Server command leases. Worker alone admits each command once. Malformed submissions and invalid Retry never wake a sleeping instance.
- Move `settlement_receipts`, `profile_turn_usage`, `profile_message_usage` and native maintenance off Server. Keep Worker accounting through Clear and restart, suppress inherited Fork costs and preserve retention. Offline Profile reads report an unavailable Computer. Never fabricate an empty result.
- Upgrade assigns legacy usage only through a verified historical owner and Computer binding. A deleted or missing Session with no reliable destination remains in `pending_handoffs` with an empty node. Count unresolved rows with `SELECT count(*) FROM pending_handoffs WHERE kind='profile_usage' AND node=''` when that table exists. Preserve the backup and recover the original binding before retrying the upgrade. Never assign these rows to today's sole Computer by default. They remain outside Profile totals until verified and acknowledged.
- Preserve populated legacy data until the owning Worker acknowledges transfer. Drop empty legacy catalogs on standalone Server. Reuse code and tests, move modules with their owners and remove redundant implementations.

## Local storage and Upgrade

Use the existing `TALOS_HOME/data/talos.db` for both the control plane and the local Worker. Each Computer uses its own local file. Only an installation running both roles contains both sets of tables. Sharing a file does not authorize either module to query the other role’s tables. Standalone Server owns exactly the six business tables listed above.

Keep Session bodies and checkpoints in their existing JSONL files under `TALOS_HOME/data/worker/execution.sqlite.history`. Preserve file names, offsets, generations and locks. Never relocate the data directory or copy Session bodies into SQLite.

Upgrade alone converts the old execution database under the exclusive startup lease. Install the execution tables, preserve sequence high-water marks and import the journal indexes in one transaction before enabling append triggers. Hold the legacy startup, execution and worktree locks through verification. A committed import marks cleanup pending (SQLite user_version 2). Verify both copies before removing the old execution.sqlite, its SQLite sidecars and obsolete locks. Resume interrupted cleanup in Upgrade before enabling runtime access (user_version 1). Preserve the source on a failed import or verification. The active locks are data/worker.startup.lock, data/worker.execution.lock and data/talos.db.worktrees.lock.

Keep published SQLx migrations immutable for existing checksums. Apply a single Worker ownership migration on top of the released Server schema. Do not replay intermediate PR schemas. No runtime compatibility reads, dual writes or projection fallback. Verify old JSONL replay, independent startup of each role and a second startup after import.

## Compatibility risks

- [Personal Agents](../feat-064-personal-agents/design.md) previously allowed offline detail from observations. This decision retires that fallback. Clients must distinguish an unavailable Computer from an empty list. Preserve the global view with authorized live reads and test pagination when a target disconnects.
- [Agent Work](../feat-067-agent-work/design.md) references current Server execution services. Future implementations should use Worker-owned execution and authorized routing. Keep related feature delivery outside this change.

## Verification

- Exercise sleeping Talo first send, follow-up, concurrent detail opens and eligible Retry. Assert one Wake per sleeping generation. Check malformed, missing, successful and mismatched Retry sources leave the sleeping generation unchanged. Repeat a successful submission from sleep and verify the original IDs and exactly one execution. Check reconnect, manual stop and registration timeout separately.

### Code reduction required for acceptance

Compare the complete PR with its merge base on `main`. Include the following evidence in the PR description.

- Show source and destination paths for moved implementations and tests, the duplicate paths removed and the remaining callers. Use rename detection and inspect moved blocks so relocations are counted once as moves.
- Report handwritten production lines added, deleted and net change across all affected modules, including shared code and adapters. Report tests, generated artifacts, migrations and documentation separately. Exclude unrelated cleanup, formatting and test deletions from the reduction claim.
- For each substantial addition, identify the missing behavior and explain why existing code could not be moved or reused. If additions dominate after accounting for moves, or the combined production footprint has not fallen substantially, revise the implementation before acceptance. Preserve regression coverage throughout.

### Behavior and compatibility

- Sign in as a regular Computer owner. Change Queue to Steer, refresh and restart the Worker. Verify only the selected Worker configuration changes. Exercise both an active Turn input and a queued follow-up, then restore the original setting. Verify another account cannot read or write the policy and a missing target never falls back to Server configuration.

- With missing or stale execution projections, submit valid and invalid Start, Retry, Steer and approval requests. Verify Worker makes each execution decision after Server authorization. Reject invalid ownership before dispatch.
- Page across two Computers with tied activity times and matching Agent IDs. Verify filters, stable order and no skipped or duplicate rows on unchanged data. Disconnect one source between pages, retry the same cursor after reconnect and verify selected-Computer queries remain independent.
- Run equivalent authorized operations over HTTP/SSE, Desktop stdio and embedded SDK. Check request, error, cursor and stream parity. Verify TUI starts no companion server and cannot acquire Desktop registration.
- Run with an embedded Worker and with a standalone Worker behind a Server that has no local Harness. Verify remote personal delivery through Talos Relay Server and direct managed dispatch. Reject cross-account IDs, stale leases, mismatched Computers and unauthorized previews.
- Exercise fixed conversations before first send. Reject substituted IDs, unauthorized child mutations, hidden roots and cross-workspace history. Verify directory uniqueness on Worker and reject late inventory after retirement.
- Restart Server with a sleeping managed instance. Verify one valid wake, stale hint rejection, cancellation of the hint and no execution on Server. Test explicit stop and retirement.
- Register a Computer with system information, send a health heartbeat, then disconnect. Verify authorized list and detail reads keep the snapshot without an outbound call. Re-register with changed and omitted information and verify replacement and retention respectively. Check a first registration without a snapshot.
- Populate distinctive names, titles, avatars, paths, prompts and settings. Inspect Server tables, rebuilds, logs and retry storage after cutover. Allow only the enumerated control fields, including the normalized Agent key. Change Worker display fields without publishing inventory and verify fresh list and detail reads. Disconnect Worker and verify explicit unavailability with no stale fallback.
- Drop responses after first send, Fork, Clear and deletion. Restart each process independently. Verify stable IDs, one admission, one workspace effect, mapping convergence and no duplicate usage. Test conflicting retries and replay after Clear. Restart during pending cancellation and verify success is withheld until cleanup is confirmed. Verify a configuration change survives delivery failure and queued work uses the committed revision.
- Interrupt observation during execution, reconnect across cursor boundaries and replay usage delivery. Verify a single terminal outcome and queue advance. Test lease revocation independently.
- Race two creates or renames with equivalent names on different Computers of one owner. Verify one winner, local rejection with the other Computer offline, independent namespaces for different owners and recovery of pending claims after a lost reply.
- Upgrade a populated installation twice, including offline owners and mixed versions. Verify import receipts, legacy data retention until confirmed, name conflicts across Computers and recovery after interrupted migration.

## TODO — Remove SQL joins

Inventory and remove every explicit and implicit multi-table join across Server and Worker, including background jobs and upgrade paths. Prefer indexed single-table reads and bounded batch lookups. Preserve authorization, snapshot consistency, ordering, pagination and atomic writes. Do not introduce per-row queries, duplicate data or Server projections. Compare query plans, round trips and latency on representative datasets before and after each change.
