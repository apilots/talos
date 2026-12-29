# Single-node Talos Server and Talos Connections

Status: implemented

[Issue #335](https://github.com/apilots/talos/issues/335) · [Registry](../REGISTRY.md) · [Working base 0f4f56e34](https://github.com/apilots/talos/commit/0f4f56e34)

## Decision and scope

Retire `talos-worker` and Managed Talo ([Spec 054](../archive/2026/feat-054-managed-talo/design.md)). Replace the distributed Server–Worker split with two clean, independent roles:

1. **Full single-node Talos runtime (`talos-server`, `app-server`, `talos` TUI/CLI).** Every Computer runs one complete product runtime in process against its own local database, files, workspaces, and stateless Agent/Harness execution engine. There is no separate `talos-worker` binary, no internal Worker gRPC transport, no Managed Talo container lifecycle, and no two-phase Server–Worker business state split.
2. **`talos-connections` (independent package and binary in this repository).** Migrate the cloud-plane pieces of Server (account/Cloud Web entry, Computer directory/management, Preview & OAuth edge routing, and remote desktop media relay) into a dedicated `talos-connections` package that depends independently on [Talos Relay Server](../../talos-rs/crates/gateway/relay-server/README.md) (`talos-relay-server`) via dependency inversion (`RelayAuthority`). `talos-server` and `app-server` no longer assemble Relay Server or Computer control-plane authority; they only keep the lightweight outbound connection & Relay client. `talos-connections` stores **zero business data**.

All existing product capabilities — including **remote desktop viewing/control**, **All Computers directory views**, **FS and S3 file storage**, **multi-process shared `TALOS_HOME` (Desktop + TUI/CLI)**, and **business layering** — remain intact except Managed Talo retirement. Standalone self-hosted `talos-server` retains direct HTTP/SSE and Web UI serving without requiring `talos-connections`, and can also connect outbound to `talos-connections` to be managed alongside other Computers under the same account. Preserve [selected Computer semantics](../refactor-054-selected-computer/design.md) and the [SDK capability contract](../../docs/architecture/CLIENT_ARCHITECTURE.md).

This design supersedes the earlier Server–Worker split draft of Spec 056, [Spec 053](../archive/2026/refactor-053-worker-ownership/design.md), [Spec 054](../archive/2026/feat-054-managed-talo/design.md), and the Worker-split persistence assumptions in [Spec 046](../archive/2026/refactor-046-worker-session-execution/design.md). Build directly on the current working tree (`0f4f56e34`), which already consolidated single-node execution, timeline, file, profile, and relay primitives, replacing live protocols before deleting retired crates so every phase compiles and passes tests.

### Explicitly out of scope (follow-up work)

- **QR-code / device pairing (T3 / Orac style).** This Spec completes the split using same-account authentication and outbound WSS Relay. Keep `RelayAuthority` decoupled from Relay transport so QR/ephemeral device pairing can plug in later without changing `talos-server` or `talos-relay-server`.
- **Cross-Computer Agent Work and Swarm delegation (#295, #279).** Same-Computer delegation runs in process inside `talos-server`. Cross-Computer collaboration will build later as peer-to-peer calls over `talos-connections` Relay (see [Cross-Computer collaboration](#cross-computer-collaboration-forward-design)).
- **Future cloud-hosted compute.** If hosted cloud instances are ever reintroduced, each instance runs a standard `talos-server` connecting outbound to `talos-connections`, with sleep/wake handled at the container/edge ingress layer rather than inside business tables or execution protocols.
- **Channel removal.** Retaining existing `bindings`, `source_type`, and `source_provider` cleanup as a separate PR.

## Product forms and entry paths

Only four runtime entry points exist across the workspace (no `talos-worker`):

| Form | Binary / App | Responsibilities |
| --- | --- | --- |
| Cloud connection plane | `talos-connections` | Serve Cloud Web UI entry, authenticate accounts, manage Computer directory (registration, leases, revocation, health, `system_info`), relay authenticated HTTP/SSE, Preview, MCP OAuth callbacks, and Remote Desktop Media streams over outbound WSS via `talos-relay-server`. Zero business tables. |
| Full node server | `talos-server` | Serve direct HTTP/SSE APIs, Web UI, and direct local/container Remote Desktop WS for self-hosted, LAN, VPS, or Docker deployments; own all local Agent, Project, Session, File, Memory, Automation, Profile, and Config state; optionally register and connect outbound to `talos-connections`. |
| Desktop local host | `app-server` | Bundled JSON-RPC stdio host for Desktop with native host bridge and full local product runtime; registers and connects outbound to `talos-connections` when signed in so Web/other devices can reach the Desktop Computer. |
| Terminal & CLI | `talos` (`apps/tui`) | Run `EmbeddedServerClient` over the in-process product runtime in `LocalOnly` mode. No HTTP loopback, child `app-server`, Desktop lease takeover, or Computer publication. `talos status` reads local bindings without claiming exclusive execution locks. |

### Request paths

- **Cloud Web / remote SDK → Computer:** `TalosClient` → HTTP/SSE or Remote Desktop WS → `talos-connections` (authenticate caller, check `caller.user_id == node.owner_user_id`, strip client credentials, inject verified delegated identity) → outbound WSS (`talos-relay-server` HTTP stream or Media stream) → destination `talos-server` / `app-server` Gateway (verify delegated identity matches current lease owner) → local Services & Execution Engine.
- **Self-hosted direct Web / SDK → `talos-server`:** `TalosClient` → HTTP/SSE or Remote Desktop WS → `talos-server` Gateway → local Services & Execution Engine directly.
- **Desktop local:** `AppServerClient` → typed IPC → JSON-RPC stdio → `app-server` Gateway → local Services & Execution Engine.
- **TUI / CLI:** `EmbeddedServerClient` → typed in-process Gateway → local Services & Execution Engine.

## Connections protocol, Relay decoupling, and Remote Desktop Media

### 1. Dependency inversion for `talos-relay-server`

`talos-relay-server` must have **zero dependency** on `talos-control-plane`, `talos-coordinator`, `talos-store`, `talos-worker-runtime`, or `agent-pb`.

```text
talos-connections
├── Auth
├── ComputerDirectory
├── LeaseService
├── OAuthCallbackRouter
└── talos-relay-server
    └── RelayAuthority (trait)
```

`talos-relay-server` defines a narrow `RelayAuthority` trait covering:
- authenticating an inbound Computer WSS handshake lease (`authenticate_lease`) and obtaining the bound `(node_id, owner_user_id, lease_expiry)`;
- verifying caller authorization for a target Computer (`authorize_relay_target(&actor, node_id)`) and preview route validity;
- observing lease renewal and revocation signals so revoked or expired leases immediately tear down both HTTP and Media streams.

`talos-connections` implements `RelayAuthority` on top of its own `ComputerDirectory` and `LeaseService`.

### 2. Independent Computer registration and lease protocol (replacing Worker protobuf)

Replace the retired `/talos/worker/{register,renew_lease,heartbeat,unregister}` protobuf endpoints (`agent-pb` / `agent-client`) with clean JSON-over-HTTPS lifecycle endpoints served by `talos-connections` (using shared types in `talos-types`):

- `POST /v1/connections/register` — authenticates Computer credential (`node_id`, `token`), accepts optional `system_info` snapshot, issues active lease `(lease_token, validity, expires_at)` and owner binding.
- `POST /v1/connections/renew-lease` — authenticates active lease, extends deadline without dropping live Relay sockets.
- `POST /v1/connections/heartbeat` — authenticates active lease, updates health and `last_heartbeat_at` only (never overwrites `system_info` collection time).
- `POST /v1/connections/unregister` — authenticates active lease, marks offline and closes active Relay sockets without deleting the Computer record.
- Owner-authenticated directory endpoints (`POST/GET/PATCH/DELETE /v1/computers/*`, credential rotation) remain on `talos-connections`, strictly enforcing `caller.user_id == node.owner_user_id`.

Only after `talos-server` and `app-server` switch to this protocol and `RelayAuthority` is live may `agent-pb`, `agent-client`, and legacy `control-plane` be removed.

### 3. Remote Desktop Media Stream over Relay

Existing HTTP forwarding on `talos-relay-server` intentionally rejects generic HTTP WebSocket upgrades. To preserve full Remote Desktop viewing and control (including self-hosted Docker Computers reached through `talos-connections`) without `AgentDesktopMedia` gRPC:

- Add a dedicated **bidirectional Media Stream** frame family on `talos-relay-server`, multiplexed over the Computer's existing outbound WSS connection (`/talos/product/connect`) on an isolated lane with bounded backpressure so media traffic never starves interactive control/HTTP streams.
- **Admission & lifecycle flow (including ticket-to-Computer routing):**
  1. Caller invokes the existing authenticated desktop stream open request targeting the selected Computer (`x-talos-computer`).
  2. The destination `talos-server` validates access, enforces per-Computer admission limits (max 2 viewers per Computer, max 2 streams per viewer, exclusive `BrowserInputMode::Control` lock, global/per-owner capacity caps), creates a short-lived (30s TTL) single-use `ticket` + `stream_id`, and returns the descriptor.
  3. Because the browser WebSocket first message carries `{ ticket, accessToken }` without `computer_id`, `talos-connections` records a transient, single-use, 30s-TTL in-memory route `sha256(ticket) → (computer_id, owner_user_id, stream_id, expires_at)` when forwarding the desktop open response (never persisted to SQLite, cleared on restart or Computer revocation).
  4. Browser viewer opens the WebSocket endpoint (`/v1/desktop/stream`) on `talos-connections` (or directly on standalone `talos-server`) and sends `{ ticket, accessToken }` as its first frame.
  5. `talos-connections` authenticates `accessToken`, atomically consumes the `sha256(ticket)` route (requiring `caller.user_id == owner_user_id` and matching `stream_id`), and calls `RelayServer::open_media(...)` to open a Media Stream to `computer_id` over WSS.
  6. The destination `talos-server` performs final ticket validation and consumes authorization before calling `channel.accept()` (`HostToRelay::MediaReady`), then pipes binary media/input frames bidirectionally with bounded channels.
  7. Closing the viewer socket, revoking/expiring the Computer lease, or closing the stream immediately cancels the Media Stream and releases the control lock on the destination `talos-server`.

### 4. MCP OAuth callback routing

Migrate transient state-hash OAuth callback routing (`McpPersonalCallback`) into `talos-connections` (in-memory only, never persisted to SQLite):
- State entries bind `(state_hash → computer_id, owner_user_id, expires_at)` with bounded capacity and short TTL.
- Expired entries, `talos-connections` restarts, or Computer revocation immediately invalidate pending callbacks (returning `400 Bad Request` / `404` without leaking state).
- Valid callbacks forward strictly to the owning Computer over Relay so OAuth tokens are exchanged and stored exclusively on the user's Computer.

## Business layering and Service–Harness commit boundary

### Inside `talos-server`, `app-server`, and `talos`

Return to a clean, single-node layering where **Service owns business workflows and persistence**, **one unified Store owns SQLite + JSONL**, and **Agent / Harness is strictly stateless**:

| Layer | Owns | Boundary |
| --- | --- | --- |
| Gateway | HTTP/SSE, JSON-RPC stdio, typed in-process Gateway, Relay host ingress (HTTP + Media), local auth/delegated-identity verification, input validation, error and stream encoding | Transport adapters only. All transports invoke the same typed application services. |
| Service & Turn Orchestration | Projects, Agents, Sessions, Turns (`TurnOrchestrator`: admission, idempotency, recording, checkpoints, settlement, recovery, Clear, Fork), Timeline/History, Files, Previews, Workspaces, Memory/Dream, Automation (Goals/Loops/native jobs), Profile, Plugins/MCP/Skills, Config | Sole owner of business logic and durable transactions. No remote Worker dispatch, no Server↔Worker double-wrapping, no unhydrated ghost records. |
| Single Store | Unified local SQLite (`TALOS_HOME/data/talos.db`), Turn JSONL (`TALOS_HOME/data/history/`), local/S3 file objects (`talos-files`), `talos.yaml` | Exactly **one** single-node persistence crate promoted from PR #343's `agent/store` and merged with remaining local fields. Zero `data/worker/` directory or `worker*` files. |
| Stateless Agent / Harness | Agent Harness, Agent Kernel, ACP & model Providers, Tool Runtime, Sandbox, Browser | **Zero persistence dependencies** (no `store`, no `sqlx`, no SQLite). Manages in-memory Provider session lifecycle, cancellation handles, streaming execution, and Tool/MCP/Browser callbacks. |

### Exact Turn execution & persistence boundary (preserving idempotency & crash recovery)

Decoupling `agent/harness` from persistence must **not** weaken persist-before-deliver idempotency (`input.rs`), Turn lifecycle/wait/cancel (`execution.rs`), or crash recovery (`harness_recording_tests.rs`). Enforce the following ordered commit boundary inside `Service` (`TurnOrchestrator`):

```text
Service (TurnOrchestrator + Single Store)
  1. Authorize caller & reserve in-memory Session/Turn execution slot
  2. Check idempotency / cleared keys and durably commit Admission (TurnSubmission or TurnInput) to Store BEFORE delivering to Provider
  3. Start or deliver input to in-memory Harness / Provider session (holding cancellation handle in memory)
  4. Durably persist each emitted Turn event & Checkpoint to Store (JSONL + SQLite) inside Service-owned EventSink
  5. Publish only durably committed events to live SSE / stream subscribers
  6. Run Settlement (token usage, title, queue advance) & startup Recovery against Store
```

- `Harness` retains **in-memory** execution lifecycle, Provider session cache, `start`, `deliver_input`, `interrupt`, and `close_session` — never reading or writing SQLite.
- `Service` owns `EventSink` persistence, `recording`, `settlement`, `dream`, `clear`, `retire`, `fork`, and `recovery`, migrating all existing `harness_recording_tests.rs` and crash-recovery tests alongside these responsibilities so zero regression coverage is lost.

## Persistence contracts

### `talos-connections` persistence

`talos-connections` has **zero business tables** (no `projects`, `sessions`, `agents`, `files`, `turn_usage`, `managed_workers`, or `pending_handoffs`):

| Table | Purpose |
| --- | --- |
| `agent_nodes` | `node_id`, `owner_user_id`, `display_name` (unique per owner via `UNIQUE(owner_user_id, lower(trim(display_name))) WHERE revoked = 0`), `status`, `health`, credential and lease hashes/expiry, `last_heartbeat_at`, `system_info`, `created_at`, `updated_at`, `revoked` (retaining permanent revocation invariants and triggers that clear credentials and block resurrection). |
| Account tables (when local auth is enabled) | `users`, `user_tokens` (or external Cloud Auth delegation with no local credential tables). |
| `management_host_identity` | Stable host identity for the connection plane instance if required by diagnostics. |

**Computer information.** `talos-connections` serves authorized Computer list and detail reads from `agent_nodes.system_info`. Computers send their snapshot on registration; heartbeats update health and `last_heartbeat_at` only and never overwrite snapshot collection time. Offline Computers keep their last reported snapshot while reporting offline availability independently from the live lease and Relay connection. Standalone self-hosted `talos-server` and local Desktop return their in-process snapshot directly.

### Single-node `talos-server` persistence

Each Computer owns **all** of its business data in one local SQLite database (`TALOS_HOME/data/talos.db`), one Turn JSONL directory (`TALOS_HOME/data/history/`), configured file storage (**retaining both FS default `TALOS_HOME/data/uploads/` and S3 backends** in `talos-files`), and `talos.yaml`. No `data/worker/` directory or `data/worker*` lock/database files exist:

- **Exactly one single-node Store crate (unified tables, zero split structs).** Promote PR #343's `agent/store` as the single persistence crate (`crates/orchestration/store`) and unify previously split tables in `conf/migrations/sqlite/0001_init.sql`:
  - `sessions` + `execution_sessions` + `session_display` → one `sessions` table;
  - `projects` + `project_details` → one `projects` table;
  - `agent_bindings` + `agent_presentation` → one `agents` table.
- **Projects and Files:** Per-owner directory uniqueness (`UNIQUE (user_id, directory)`), project metadata, and `files`/`file_tags` live in `data/talos.db` and serialize file attachment vs Project deletion inside a single SQLite `BEGIN IMMEDIATE` transaction. Both FS (`data/uploads/` default) and S3 object storage backends remain supported.
- **Agents:** Agent definitions, display metadata (avatar, model preference, revision), fixed conversation bindings, and per-Computer name uniqueness live on the owning Computer. Removing an Agent stops its Provider while keeping historical Sessions readable and retirable without recreating the Agent.
- **Sessions, Turns, Timeline, and Recovery:** Session metadata, settings, child subagent trees, Turn admissions/idempotency (`turn_submission`, `turn_input`), `cleared_session_inputs`, checkpoints, `timeline` positions, notices, Fork cutoffs, Clear generations, and recovery state all live together in `data/talos.db` + `data/history/` JSONL.
  - **Timeline sequence bounds:** `timeline.event_seq` is an independent monotonically increasing `INTEGER PRIMARY KEY AUTOINCREMENT` distinct from `execution_events.event_offset`. Start fresh databases at a fixed high base (`1 << 50`, i.e., `1125899906842624`, monotonic thereafter within `[2^50, i64::MAX]`) rather than mixing low offsets, keeping public timeline cursors unambiguously separated from journal offsets without relying on randomness for collision avoidance.
- **Automation, Memory, Profile, and Config:** Goals, Loops, Dream Memory cursors/formations, local Profile accounting (`turn_usage` preserved through Clear and restart, Fork inherited costs suppressed), `sessionMessageSendPolicy` (`agent.message_queue.default_send_policy` in `talos.yaml`, saved without runtime reload), and native job pause controls (`profile-usage-retention`, `dream-memory-maintenance`) all live and run locally on every `talos-server` and `app-server`.

## Multi-process `TALOS_HOME` and local identity boundaries

### Shared `TALOS_HOME` concurrency (Desktop + TUI / CLI)

A single Computer can run multiple local processes against the same `TALOS_HOME` (e.g., Desktop `app-server` alongside `talos` TUI or `talos status`):

- Retain cross-process file locks under domain-named paths: `data/startup.lock`, `data/execution.lock`, `data/session-locks/`, and `data/talos.db.worktrees.lock`.
- **Execution & recovery exclusion:** A second runtime joining an already active `TALOS_HOME` must **never** interrupt or fail-recover an active Turn owned by the first runtime (preserving the invariants verified in `startup_tests.rs`). Whole-store orphan recovery runs only when holding the exclusive initializer lease (`data/execution.lock`).
- **Single-instance background maintenance:** Only the process holding the exclusive execution/maintenance lease runs scheduled `profile-usage-retention`, `dream-memory-maintenance`, and Goal/Loop background scanners.
- **Read-only CLI commands:** `talos status` reads local bindings without acquiring `data/execution.lock`.

### Local anonymous identity vs Cloud account binding

Preserve strict ownership boundaries across local-only and cloud-linked lifecycles:

- **Anonymous local mode (`auth_disabled`):** Data is owned by the local anonymous principal. On first Cloud sign-in/registration, bind the local Computer's admitted owner (`local_owner`) to the authenticated account; reject anonymous reads/writes against records owned by a different account (`has_owner_outside_anonymous_scope`).
- **Sign-out / account switch:** Signing out clears the active registration lease and closes outbound Relay sockets without deleting local data. Switching to a different Cloud account on the same `TALOS_HOME` must **not** grant access to the previous account's Sessions, Projects, Files, or Profile totals (enforce `owner_user_id` scoping on every query).
- **Registration revocation:** Revoking a Computer on `talos-connections` terminates remote Relay access permanently while leaving the user's local data accessible locally to its owner.

## Global directory semantics, Agent naming, and multi-Computer UX

### Agent naming (`agent_name@computer_name`) and Computer name disambiguation

- **Per-Computer Agent uniqueness:** Agent names are unique **within a single Computer** (`lower(trim(name))`), enforced locally by that Computer's `talos-server`. `talos-connections` stores no Agent bindings or name claims; offline Computers never block creating or renaming Agents on online Computers.
- **Per-owner unique Computer `display_name`:** Enforce case-insensitive trimmed uniqueness on `agent_nodes.display_name` per `owner_user_id` among active (`revoked = 0`) Computers in `talos-connections`.
- **Wire identity vs display:** Wire APIs and mentions always bind immutable `(computer_id, agent_id)`. Cross-Computer display uses `agent_name@computer_name` (falling back to `agent_name@computer_name (<short_id>)` if an unlinked local alias ever collides).

### All Computers directory queries (SDK-side aggregation)

Preserve the existing **All Computers** UX ([Spec 064](../feat-064-personal-agents/design.md)) and optional-`nodeId` SDK contract while keeping `talos-connections` **zero business tables**:

- **When `nodeId` (or selected Computer) is specified:** Route directly to that single Computer. Unavailability returns explicit `ServiceUnavailable` for that Computer.
- **When `nodeId` is omitted (All Computers view — e.g., Agents / Projects / Sessions global list):**
  1. The **SDK / client** fetches the authorized Computer directory from `talos-connections` (identifying online vs offline Computers).
  2. **Deterministic global cursor semantics:** Global ordering is `(lastActivity DESC, computerId ASC, resourceId ASC)` (falling back to `createdAt` when `lastActivity` is absent). The cross-Computer cursor encodes the exact global sort key of the **last emitted row** `{ timestamp, computerId, resourceId }` — never per-Computer opaque offsets.
  3. For a page of size `N`, the SDK concurrently requests up to `N + 1` rows strictly after that global boundary from each **online** Computer, merges and sorts all returned rows, emits the first `N` rows, and discards unconsumed rows (so they are never skipped on the next page). `nextCursor` is emitted iff more than `N` merged rows exist or any online source has more rows.
  4. **Partial offline visibility & mid-pagination disconnects:** Offline Computers are reported explicitly alongside merged online results (`unavailableComputers` metadata / UI banner) instead of fabricating empty results. If a Computer disconnects mid-pagination, it moves into `unavailableComputers` without corrupting the global boundary cursor; on reconnect/refresh, the same boundary resumes deterministically.
- **Single-Computer sections (Memory, Profile, Files, Settings, Native Jobs):** Operate strictly against the selected Computer. When offline, every read returns explicit `ServiceUnavailable` and renders an explicit offline/retry state (never empty lists, empty Memory states, or zeroed Profile totals).
- **Settings resilience & client parity:** Preserve Settings navigation during directory outages; only issue `config/get` when authorized for the selected Computer (`canManageConfig`). HTTP/SSE, Desktop stdio, and `EmbeddedServerClient` apply identical selected-Computer routing, including `read_profile` and `list_agents`.

## Cross-Computer collaboration (forward design)

- **Same-Computer collaboration (#292 `session/send`, #295 Agent Work Phase 1, single-Computer Swarm):** Executes entirely in process inside one `talos-server` with single-database transactions and direct Harness/Tool dispatch.
- **Future cross-Computer collaboration (`agent_a@computer_1` → `agent_b@computer_2`):**
  - `talos-connections` serves as the same-account peer directory and issues scoped cross-Computer delegation grants.
  - Computer 1's `talos-server` calls Computer 2's standard `talos-server` HTTP/SSE API through `talos-connections` Relay (reusing `talos-relay-server`, command idempotency keys, and SSE cursor replay).
  - Offline durability stays on the initiating `talos-server` (persisted pending outbound delegation retried on peer reconnect), guarded by an explicit machine-to-machine trust/approval policy.

## Security boundaries

- **Owner isolation:** Every Computer belongs to one `owner_user_id` (or anonymous local owner in auth-disabled local mode). `talos-connections` enforces exact account match before relaying HTTP, Media, or OAuth traffic; server administrators cannot read, configure, mutate (`owned_node`), or execute on another user's Computer.
- **No credential forwarding:** `talos-connections` strips caller `Authorization` and `Cookie` headers before forwarding over WSS and injects a verified internal identity envelope. The receiving `talos-server` / `app-server` verifies that identity against its active registration lease owner and rejects forged external headers.
- **Preview isolation:** Personal preview URLs use single-label wildcard subdomains (`r-<computer-base36>-<preview-base36>.*`) forwarded only for `GET`/`HEAD`/`OPTIONS` on `/v1/file-previews/resources/`. Preview authorization, scope, expiry, and revocation remain on the owning `talos-server`.
- **Desktop Media isolation:** Single-use 30s ticket, per-Computer viewer/control limits, bounded channels, and immediate teardown on lease revocation or viewer disconnect.
- **Revocation:** Deleting/revoking a Computer on `talos-connections` permanently clears its credentials and lease, tears down active HTTP and Media Relay sockets, rejects registration resurrection, and leaves the Computer's local data untouched.
- **Future pairing boundary:** `RelayAuthority` checks an abstract verified grant (`owner_user_id` match today; scoped device/QR pairing grant later) so adding QR pairing does not weaken owner isolation.

## Target layout

```text
conf/
  migrations/
    sqlite/0001_init.sql        # Sole single-node unified schema (all tables, indexes, triggers, timeline base 2^50)
    connections/0001_init.sql   # Sole talos-connections schema (agent_nodes + unique display_name + revocation triggers + optional auth)
talos-rs/
  bin/
    talos-connections/          # Cloud connection plane binary (depends on talos-connections crate)
    talos-server/               # Complete single-node HTTP/SSE/WS server + direct Web UI + optional outbound Relay client
    app-server/                 # Desktop stdio host + native bridge + full local runtime + optional outbound Relay client
  apps/
    tui/                        # `talos` TUI & CLI (in-process EmbeddedServerClient, LocalOnly)
    sdk-embedded/               # Typed in-process Rust client
    app-server-test-client/     # Protocol test client
  crates/
    connections/
      talos-connections/        # Independent package: Auth/Cloud Web entry, ComputerDirectory, LeaseService, OAuthCallbackRouter; implements RelayAuthority & depends on relay-server
    gateway/                    # core, http, app-protocol, app-server, sdk, relay-server (zero control-plane dependency; HTTP + Media streams via RelayAuthority trait)
    orchestration/
      service/                  # Unified single-node Service + TurnOrchestrator (admission/recording/settlement/recovery/dream) + inlined local domain modules
      store/                    # Sole single-node persistence crate (promoted from PR #343 agent/store + merged local fields)
      router/                   # Local Agent routing (Channel cleanup deferred to separate PR)
    agent/                      # Strictly stateless execution: harness (no store/sqlx), kernel, provider-{kernel,acp,antigravity,claude,codex,pi}
    action/                     # tools, tools-policy, tools-sandbox, sandbox-spi, {macos,linux,windows}-sandbox, mcp, browser, plugin, skills
    cognition/                  # memory
    perception/                 # channels (separate follow-up removal)
    infra/                      # auth, automation, config, error, logging, storage, system-info
    common/                     # types, agent-api, slimmed agent-protocol (no RPC codecs), file-preview, fs, guard-task, knowledge-format, llm, prompt, run-control
    app/
      talos-base/               # Single-node runtime composition + lightweight outbound Connections/Relay client
      talos-files/              # Renamed from talos-worker-files (FS default data/uploads/ + S3 backend)
```

Retired binaries and crates (`bin/talos-worker`, `agent-pb`, `agent-client`, `worker-runtime`, `orchestration/coordinator`, `orchestration/control-plane`, `app/talos-worker`, duplicate `agent/store`, and legacy `app/talos-upgrade` importers) are removed in Phase 4 after their replacements are verified.

## Local storage and breaking schema reset

**This change is explicitly a breaking schema change and breaking upgrade. Carry zero historical migration or compatibility baggage, while never mutating an incompatible legacy database.**

1. **Read-only legacy detection before any write.**
   - Before running any DDL, creating tables, or mutating any file, open existing `data/talos.db` in read-only inspection (and check for legacy `data/worker/execution.sqlite`).
   - If the database contains pre-reset `_sqlx_migrations` entries or retired legacy tables (`agent_events`, `worker_event_projection`, `managed_workers`, `pending_handoffs`, etc.) or a legacy `data/worker/execution.sqlite` exists, **abort startup immediately without writing a single byte** and return a clear breaking-upgrade diagnostic instructing the user to back up and start with a fresh `TALOS_HOME`.
2. **Squash all historical migrations into one clean SQL per role.**
   - Remove all 64+ historical files under `conf/migrations/sqlite/`, `conf/migrations/worker_files.sql`, and `talos-upgrade/src/legacy_execution/`.
   - Single-node `talos-server` / `app-server` / `talos` owns **one** clean initial migration (`conf/migrations/sqlite/0001_init.sql`) using `BEGIN IMMEDIATE`, including the `timeline` sequence base (`1125899906842624`).
   - `talos-connections` owns **one** clean initial migration (`conf/migrations/connections/0001_init.sql`) defining only `agent_nodes` (with unique per-owner `display_name` and revocation triggers) plus optional local auth / host identity tables.
3. **Clean domain-named `TALOS_HOME/data/` layout (zero `data/worker*`).**
   - `data/talos.db`, `data/history/` (Turn JSONL), `data/uploads/` (FS default; S3 also supported), `data/acp/`, `data/memory-index.sqlite`, `data/startup.lock`, `data/execution.lock`, `data/session-locks/`, `data/talos.db.worktrees.lock`.
   - Fresh runs never create `data/worker/`, `data/worker*`, or `data/managed-worker.lock`.

## Known defects from the `0f4f56e34` base to fix during consolidation

- Restore `timeline` sequence separation (`>= 2^50` base) on fresh database initialization.
- Fix `product_relay_tests` to create Sessions through the real service path rather than bypassing detail storage.
- Fix `EmbeddedServerClient::read_profile` to honor selected/remote Computer routing.
- Fix `MemoryPage` (`useMemoryPage.ts`, `MemoryPage.tsx`) to display explicit unavailability instead of empty states when the selected Computer is offline.
- Fix `SettingsComposerSection.tsx` to avoid issuing `config/get` when `canManageConfig` is false.
- Fix `read_only = 1` local Session detail reads (`get_session`) to match `list_sessions`.
- Fix `owned_node` so Admin cannot mutate another user's Computer metadata.
- Update `docs/reference/RUST_MODULES.md` and `docs/reference/RUST_MODULES_zh.md`.

## Execution phases (keep every phase compilable and testable)

Deliver on top of `0f4f56e34` in five ordered phases so live capabilities (registration, Relay, Remote Desktop Media, single-node execution) are replaced and verified **before** deleting old crates:

1. **Phase 1 — Decouple Relay & define Connections registration/lease/media protocols:** Introduce `RelayAuthority` trait in `talos-relay-server` (removing its dependency on `talos-control-plane` and `agent-protocol`), define JSON-over-HTTPS Computer registration/renew/heartbeat/unregister endpoints (`talos_types::connection`), and add bidirectional Remote Desktop Media Streams to `talos-relay-server`. *Gate: `cargo tree -p talos-relay-server` confirms zero transitive dependency on `talos-control-plane`, `agent-protocol`, `talos-store`, `talos-coordinator`, or `talos-worker-runtime` (the remaining `talos-types → agent-pb` re-exports are replaced with native Rust types in Phase 4 when `agent-pb` is removed).*
2. **Phase 2 — Extract `talos-connections` package & binary (HTTP + Preview + OAuth + Remote Desktop Media):** Create `crates/connections/talos-connections` + `bin/talos-connections` with `conf/migrations/connections/0001_init.sql` (zero business tables, per-owner unique `display_name`, owner-only `owned_node`), implement `RelayAuthority`, transient OAuth callback routing, and transient `sha256(ticket) → (computer_id, owner_user_id, stream_id)` Desktop Media ticket routing, and switch `talos-server`/`app-server` outbound clients to the new Connections + Media Relay protocols. *Gate: Two Computers connect to `talos-connections` over WSS with HTTP/SSE, Preview, OAuth, and Remote Desktop Media all passing E2E.*
3. **Phase 3 — Unify single-node Store, switch SQL migration directory atomically, merge local Services, and extract stateless Harness:** Promote `agent/store` + merged tables into unified `crates/orchestration/store`, atomically replace `conf/migrations/sqlite/` with the sole `conf/migrations/sqlite/0001_init.sql` (deleting the 64+ historical SQL files and `worker_files.sql` in the same step so SQLx `Migrator` never scans mixed old/new scripts) with a read-only pre-reset DB guard before any write; move storage paths off `data/worker*` to `data/history/` & `data/*.lock` preserving multi-process `TALOS_HOME` locks and local/cloud identity boundaries; move Turn admission-before-delivery, `recording`, `settlement`, `event_sink`, `dream`, and `recovery` (with their tests) into `orchestration/service` while removing `store`/`sqlx` from `agent/harness`; fold retained `talos-worker` local modules into `service` (retaining FS + S3 in `talos-files`); run local `profile-usage-retention` and `dream-memory-maintenance` on every node. *Gate: Single-node full feature, idempotency, crash-recovery, and multi-process `startup_tests` pass.*
4. **Phase 4 — Delete retired Worker, Managed Talo, old RPC, `agent-pb` re-exports, and legacy upgrade baggage:** Replace the remaining `pub use agent_pb::*` re-exports in `talos-types` with native Rust structs, and remove `bin/talos-worker`, `agent-pb`, `agent-client`, `worker-runtime`, `orchestration/coordinator`, `orchestration/control-plane`, `app/talos-worker`, duplicate `agent/store`, `pending_handoffs`, legacy `talos-upgrade` importers, and Managed Talo backend/frontend/E2E; decouple `talos-base`/`talos-server` from `talos-relay-server` server-side assembly. *Gate: `cargo tree -p talos-relay-server -i agent-pb` returns empty, and the full workspace builds cleanly with zero retired crates or tables.*
5. **Phase 5 — Client/SDK aggregation, frontend polish, docs & full verification:** Implement SDK-side `All Computers` concurrent aggregation with explicit offline Computer status and `agent_name@computer_name` display, fix `EmbeddedServerClient::read_profile`, `MemoryPage`, `SettingsComposerSection`, `read_only=1` session reads, update `RUST_MODULES*.md`, and pass all Rust, frontend, and E2E gates.

## Verification and acceptance criteria

### Architecture & code hygiene

- `talos-relay-server` has zero dependency on `talos-control-plane`, `talos-store`, `talos-coordinator`, `talos-worker-runtime`, or `agent-pb`.
- `bin/talos-worker`, `agent-pb`, `agent-client`, `worker-runtime`, `orchestration/coordinator`, `orchestration/control-plane`, `app/talos-worker`, and `pending_handoffs` are removed from the workspace.
- Strictly **one** single-node persistence crate exists, and `crates/agent/harness` has **zero** dependency on `store` or `sqlx`.
- `talos-connections` is an independent package depending solely on `talos-relay-server`, and its database contains zero business tables.
- Report handwritten production lines added/deleted/net against `origin/main` and `0f4f56e34` as an observed outcome (never sacrificing module boundaries or testability to chase line counts).

### Functional, multi-process, and security behavior

- **Standalone `talos-server`:** Start `talos-server` with no `talos-connections`. Serve Web UI and direct Remote Desktop WS, create Projects/Agents/Sessions, upload/preview Files (FS & S3), run Turns/Subagents/Queue/Steer/Clear/Fork/Cancel/Compaction, run local Dream Memory and Profile retention, and persist `sessionMessageSendPolicy` without reload.
- **`talos-connections` + remote Computers + Remote Desktop Media:** Connect two Computers (`talos-server` and Desktop `app-server`) under one account to `talos-connections` over outbound WSS using the new JSON registration/lease protocol. Verify HTTP/SSE streaming, Preview subdomain isolation, MCP OAuth callback relay (including TTL expiry & restart invalidation), **Remote Desktop Media Stream viewing/control** (single-use ticket, viewer/control conflict, backpressure, lease revocation teardown), and explicit `ServiceUnavailable` on disconnect. Reject cross-account access and Admin mutation/access to another user's Computer.
- **Per-Computer Agent naming & SDK All Computers aggregation:** Create Agents with the same name on two Computers of the same owner (including while one is offline); verify local uniqueness on each Computer, per-owner unique Computer `display_name`, `agent_name@computer_name` display, and SDK `All Computers` concurrent merge/sort/pagination with explicit offline Computer status.
- **Stateless Harness & crash recovery:** Verify persist-before-deliver for `turn_submission` and `turn_input`, duplicate/pre-Clear key rejection without killing running Turns, checkpoint recovery after restart, and migrated `harness_recording_tests` passing under `orchestration/service`.
- **Multi-process shared `TALOS_HOME` & identity boundaries:** Run Desktop `app-server` and `talos` TUI/CLI against the same `TALOS_HOME`; verify second runtime cannot interrupt an active Turn of the first runtime, `talos status` does not claim `data/execution.lock`, and sign-out / account switch / revocation preserve strict owner isolation.
- **Fresh DB & read-only legacy guard:** Fresh DB initializes from `0001_init.sql` (`timeline` sequence `>= 2^50`), creates zero `data/worker/` or `data/worker*` files, and restarts idempotently. Opening a pre-reset legacy DB or legacy `data/worker/execution.sqlite` fails closed before any write and leaves legacy files byte-identical.
- **Frontend & client parity:** Verify `EmbeddedServerClient::read_profile`, `MemoryPage` offline error state, `SettingsComposerSection` permission gate, and retryable failed Project deletion.
- **Full CI green:** All Rust checks/Nextest suites, frontend checks (`pnpm --dir talos-app check:repo`), and E2E suites (including Remote Desktop over Relay) pass.

## TODO — Follow-up work

- **QR-code / device pairing:** Plug short-lived device pairing grants into `talos-connections`'s `RelayAuthority` for frictionless mobile/Web access (T3 / Orac style).
- **Cross-Computer Agent Work & Swarm:** Enable peer-to-peer delegation (`agent_a@computer_1` → `agent_b@computer_2`) over `talos-connections` Relay with explicit cross-Computer trust policies and durable offline retries.
- **SQL join audit:** Audit and simplify remaining single-node multi-table SQL joins where indexed single-table reads improve clarity and latency.
