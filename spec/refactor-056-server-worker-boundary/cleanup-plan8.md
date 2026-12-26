# Spec 056 cleanup plan 8 — Preserve product behavior and enforce layer ownership

[Design](design.md) · Previous review in cleanup plan 7 · [PR #347](https://github.com/apilots/talos/pull/347)

**Merge decision — hold.** Compare the integrated candidate `1926edcaa` to the
[phase-one main baseline](https://github.com/apilots/talos/tree/40c017337e6005fa243a35c6139c6bc7fef688d0).
The earlier local implementation was `3681076ef`. The reviewed remote PR still
pointed to `41dedea39`. Local verification applies only to the tree exercised.
At every integration, record the new main and candidate revisions, keep this
baseline for behavior comparisons and repeat the affected checks.

**Retire hosted Managed Talo compute and the messaging Channel integration.** Removing distributed Worker RPC,
its routing machinery and obsolete abstractions must preserve every other user
operation, including remote access to personal Computers. Contract changes can
ship atomically across consumers. There is no compatibility shim or automatic
data conversion. Only `talos-upgrade` may perform a one-time migration of
an older installation. This review migrates no installed instance and deletes
no Cloud records. Preserve supported read-only history, including imports.
Runtime configuration rejects a saved Agent `revision`. The live content hash
still drives optimistic concurrency. Never reset a user home for testing.

## Target architecture

### Requests, authorization and execution

```text
Web / Desktop / TUI / CLI / third-party clients
  -> TypeScript or Rust SDK
     -> direct HTTP/SSE ----------------------------------------+
     -> selected Computer via Connections                       |
        -> Relay server -> forwarded request over outbound WSS  |
        -> HTTP Gateway Relay adapter -> local router -----------+-> HTTP adapter
     -> JSON-RPC over stdio or WebSocket --------------------------> app-server
     -> in-process ------------------------------------------------> Embedded
                           adapters -> Gateway
                                       -> TalosService
                                          -> authorize actor and target
                                          -> Store (bindings, state, receipts)
                                          -> ordinary or dedicated Session
                                             -> Turns (one path)
                                                -> SessionGate + SessionOwner
                                                -> durable admission
                                                -> private invocation
                                                   -> AgentProvider
                                                      -> Kernel -> LLM
                                                      -> ACP -> native Agent
```

Connections authenticates and selects the Computer. Host manages connection
startup, lease renewal, reconnects and teardown. The HTTP Gateway Relay adapter
checks delegated ownership, dispatches product requests to the local router
and streams HTTP responses and media over the outbound socket. WebSocket direction does not determine who initiated a product request.
Standalone clients can reach the local product without the directory. Host
assembly installs Providers, hooks and Session tool callbacks. Agents owns
definitions, reserved conversations and retirement. Service checks the stored
binding and workspace for each Session operation.

### Feedback, persistence and subscriptions

```text
Kernel / ACP -> typed AgentEvent -> AgentEventSink in the private Harness
   -> ExecutionEventJournal implemented by Service -> Store append
   -> in-process progress after append
RunControl -> cancellation observation and cleanup confirmation
   -> settlement -> Store checkpoint + terminal outcome + usage or pending receipt
Store committed journal -> Turns delivery (cursor, acknowledgement)
                        -> Timeline publication and cursor replay
Service changes -> volatile ActiveTurnChanged / MessageQueueChanged / AutomationChanged
                  +-------------------------+
                  v                         v
             Gateway Timeline          Gateway change subscriptions
                  -> HTTP SSE (direct or relayed) / app-server notifications / Embedded
                  -> SDK subscription -> client callback, replay or snapshot refresh
Agent Session tool -> SessionToolControl -> Service caller checks -> authorized operation
```

- Trace the callback contract in `agent-api/event.rs`, `agent-protocol/run.rs`,
  `agent/harness/src/event_sink.rs` and Service `turns/invocation/{mod,recording}.rs`.
  Agent code receives a journal capability. Service supplies the Store adapter
  and the authorized tool implementation in `turns/tools/send.rs`.
- Store `execution/{write,usage}.rs` retains pending usage for replay on failure.
  Service `turns/delivery.rs` checks delivery progress before releasing terminal
  facts. Timeline reads committed facts and notices. Volatile change notices
  have no replay cursor. Refresh snapshots after a gap. For shared homes the
  subscriber reads a Store automation change token alongside local notices.
  This lets a peer observe an idle Loop stop without a new Timeline event.
  Repeated observations of the same token coalesce. Access checks and receiver
  wiring stay in `timeline/access.rs`. The subscriber never starts Automation.
- Service `timeline/subscription.rs` observes receiver closure, lag and
  interruption. Gateway `core/src/timeline.rs` projects close reasons and errors.
  HTTP defaults to closing on a terminal event for a selected Turn and to
  closing when idle. Explicit options survive SDK forwarding. JSON-RPC
  unsubscribe aborts and joins the target subscription. Cancelling a reader
  stops observation. Interrupting execution requires a separate Turn command.
- JSON-RPC carries a subscription ID on each Timeline event, change and close.
  The SDK forwards the Timeline ID as the second callback argument. Desktop
  routes events to the original renderer subscription after a restart and
  retains each Computer, Turn filter and cursor separately. Frames received
  before acknowledgement are delivered in order only to the matching ID.
  Unsubscribe removes that reader. Callback errors precede an immediate close.
  HTTP change bodies retain their stream-local shape.

| Owner | Owns | Forbidden dependencies or decisions |
| --- | --- | --- |
| Clients and SDK | Transport, interaction, typed model and selected Computer | Store, execution state, business authorization, invented Agent identities |
| Connections | Account, directory, lease revocation, opaque relay and route grants | Business Store, Service, Provider and inspection of product JSON for routing |
| Gateway adapters | Authenticate transport, translate wire data, project typed streams, delegate through Gateway | SQL, direct Provider calls, reaching through Service fields to implement product operations |
| talos-base | Build concrete Providers, resources, host jobs and process lifecycle | Per-request Session authorization, memory consumption policy, direct business mutations |
| Service | Access, domain rules, gates, execution, durable state via Store | Concrete vendor construction, transport policy, duplicated owner or busy state |
| Store | Persistence, transactional consistency, projections and bounded queries | Business policy, callbacks into Service, Gateway and Agent execution |
| Agent | Provider execution, native handles, tools and lifecycle | Product SQL, business Store, Service, Gateway, independent product ownership |

Shared contracts, composition-time wiring and the Connections directory database
are allowed. Keep one compile-time direction per responsibility. Test fixtures
must stay outside production. Do not recreate Coordinator, AgentRouter, registry,
execution engine or a forwarding layer. Defer crate extraction.

### Session invariants

- The home page and Projects create ordinary Sessions with an explicit
  `providerKind`. Continue using the persisted target. Never synthesize an Agent ID.
- Agents owns registration, updates, disablement, retirement and one reserved
  primary conversation per Agent. Its first Turn omits Provider, Project and
  directory overrides. Resolve ownership by the saved conversation and tree root.
  Never fall back to a shared Provider for a disabled or retired Agent.
- Children inherit the root and Provider. Automation resumes its bound primary.
  Authorized interactions use Session IDs for list, search, read and send.
- Only ordinary primaries can create a Fork. Preserve the selected completed
  prefix, independent native binding, workspace checks, idempotency and authorized
  replay after source deletion. Reject dedicated and child sources before effects.
- Close releases one idle Session's live resources. Clear resets history and
  Provider state. Delete retires the Session. Shutdown drains the host. Test
  each operation independently, including subsequent resume and peer isolation.

## Service directory ownership

Target production layout. Keep the existing files that implement these behaviors
until their replacements have call-site and regression coverage.

```text
src/
  lib.rs                 public exports and module declarations
  service.rs             business entry points and dependency composition
  access/                actor, resource ownership and authorization
  account/               login, account lifecycle and identity switching
  computer/              selected Computer and local management capabilities
  config/                validation, updates and reload
  agents/                definitions, catalog, inventory and retired instances
  sessions/              create, ownership, settings, history, children, fork,
                         send, title, worktree binding, clear and delete
  turns/                 start, retry, interrupt, input, compact, admission,
                         settlement, delivery and recovery
    session_gate/        reservations, persisted markers and cleanup fencing
    invocation/          private Harness, Provider calls, recording and cleanup
    queue/               message queue and ordered dispatch
    subagent/            authorized child execution and interaction
    tools/               scoped tool capabilities for an admitted Turn
  timeline/              committed cursors, replay, snapshots and subscriptions
  automation/            job policy, scheduling, decisions and receipts
  workspace/             Git, worktrees, documents, skills and memory resources
  plugins/               plugin catalog, credentials, MCP and OAuth
  file/                  file access, preview grants, attachments and tool images
  desktop/               desktop access and viewer grants
  project.rs + project/  Project metadata and lifecycle
  profile.rs + profile/  usage reporting and retention
  model.rs + model/      authorized model catalog queries
  test_support/          test-only fixtures
```

Use a directory when the domain has independently maintained subcomponents.
Keep `mod.rs` focused on the module surface. Preserve separate tests and existing
file-size limits. Directory count and LOC are diagnostics, never completion
criteria. Keep preview, desktop and OAuth maps with their domain owners.
Retain per-target Provider instances, with shared ordinary targets by kind and
dedicated targets by Agent identity. Construction and draining have one owner.

## Work order and acceptance

Unchecked items remain open. A code change alone cannot close an item.
Independent Store work may proceed in parallel with contract restoration.
Keep correctness fixes ahead of structural moves and update tests in the same change.

### Local status by work item

**The initial local review covered 20 of 21 items. R09 is partial.** This count
covers distinct remediation IDs, including both parts of R09 as one item.
The separate reviews R03, R06, R12 and R13 do not add four more work items.
F01 already accounts for the reopened R11. All 12 release scenarios remain open.

| Group | Locally verified IDs | Partial ID | Total |
| --- | --- | --- | --- |
| Public behavior | F01, F02, F03, F04 | — | 4 |
| Correctness and ownership | R01, R02, R04, R05, R07, R08, R10 | R09 | 8 |
| Boundaries and retirement | B01, B02, B03, B04, B05, B06, B07, B08, B09 | — | 9 |

### Phase 1 — Restore public behavior

- [x] **F01 · Reopen R11.** The previous review used an intermediate no-op.
  [Main's close path](https://github.com/apilots/talos/blob/40c017337e6005fa243a35c6139c6bc7fef688d0/talos-rs/crates/orchestration/service/src/execution/state.rs#L353-L363)
  reaches a real Provider close. The reviewed pre-fix candidate returned JSON-RPC -32601 and
  removed one of 123 SDK methods. Restore HTTP, stdio, SDKs, Desktop IPC and TUI
  through the concrete Gateway, authorized Service, owner, gate and invocation.
  Test foreign and busy rejection, repeated cold close, two Sessions sharing a
  connection, preserved history and binding, resume across restart, failed cleanup
  and shutdown on quit. Exercise the public path without a test-only close API.
- [x] **F02 · New.** The optional TS stdio integration case omitted `providerKind`
  and returned `invalidRequest` in an isolated app-server. Fix the caller and
  audit all raw and generated clients. Keep ordinary first-Turn validation strict.
  Run a deterministic wire test plus the controlled-model integration when available.
- [x] **F03 · New.** Compare generated method and HTTP route inventories to main.
  Check parameter semantics, errors and side effects as well as names. Compare
  removed tests with replacement coverage. The local comparison is complete.
  See the matrix for remaining transport, credential and hardware coverage.
- [x] **F04 · New.** Resuming an existing terminal Session must respect its
  saved Provider and directory without assigning a default Kernel or synthesizing
  an Agent. Removing selected-session scans also left foreground CLI automation
  without an owner after its first occurrence. Drive only the exact authorized
  Goal or Loop started or resumed by the command. Filter receipts before paging.
  Prove a second timed occurrence, peer stop, Goal resume, isolation from other
  work and read-only observation. TUI and CLI never start a background scheduler.

### Phase 2 — Correctness and lifecycle

- [x] **R09 · Recoverable operations.** The same-home owner can recover
  abandoned pre-admission markers on start or patch. Matching, proven Kernel
  Clear or Retire may retry or replay once. Tests cover peer exclusion, late
  callbacks, reopened SQLite, committed Clear and cancellation during Dream.
- [ ] **R09 · Unconfirmed cleanup.** Tests establish that unconfirmed native,
  unidentified and Dream cleanup stays fenced after restart. Release requires
  proof from the resource owner. No independent confirmation exists for these
  cases. A missing handle, process restart or idle journal cannot release them.
- [x] **R01 · Carry-over.** Validate proposed settings and effective checkout under
  one reservation before committing either. Recheck captured versions. Journal
  Git operations. On conflicting ACP placement combined with a valid model change,
  settings, binding, checkout, notices and receipts remain unchanged across retry.
  Preserve Kernel tool worktrees, concurrent patch checks and Git failure recovery.
- [x] **R10 · Carry-over.** Replace the fixed first 256 rows with a bounded ordered
  keyset scan. Advance past occupied and failed rows, wrap and recheck ownership.
  Test 257+ rows, first page held, failure, restart between pages, release and
  exactly-once settlement with no reader. Keep Timeline strictly read-only.
- [x] **R08 · Carry-over.** Make live attachment atomic or consume construction
  state once. Repeated construction through cloned capabilities returns Conflict
  without panic or partial publication. First Service remains usable until shutdown.
- [x] **R07 · Carry-over.** Validate fallible inputs before spawning. Cancel and
  join all started tasks on any later error. Handle malformed auth cache and
  injected late failure. Preserve the first stdio drain error across final
  shutdown, with one owner per task and immediate home reuse.
- [x] **R02 · Carry-over.** Collect completed reload drains during normal operation.
  Preserve failures for retry. Include lock wait in the shutdown deadline. Prove
  release by weak references and race concurrent delete against shutdown.

### Phase 3 — Remove responsibility cycles

- [x] **R04 · Carry-over.** Use one SessionOwner per host. Verify concurrent
  admission and maintenance observe the same owner and peer identity.
- [x] **R05 · Carry-over.** Sessions may read committed state. Move orphan recovery
  to Turns and owner maintenance. Queue list, automation snapshots, history and
  Timeline reads must leave markers, journal, leases and receipts unchanged.
- [x] **B01 · Host authorization.** Move persisted Session resource authorization
  from `talos-base/agent_resource_authorization` to Service access. Test user,
  namespace, Agent, workspace and Provider mismatch on attachments and tool images.
- [x] **B02 · Dream.** Service owns eligibility, cursors and acknowledgement.
  Local tests cover two users, excluded ACP execution, cancelled formation,
  restart and usage replay. Test actual model and process termination separately.
- [x] **B03 · Access.** Resource access checks visibility. Sessions and Projects
  own writes, Agents resolves definitions and Turns selects execution. Local
  tests cover foreign targets and ownership. Cross-client denial parity remains.
- [x] **B04 · Automation.** Authorized Turn APIs replace direct private access.
  Tests cover foreground ownership, repeated dispatch, pause/resume and
  invalidations. Network handoff and long-running schedules remain.
- [x] **B05 · Agent assembly.** Host installs Browser, Worktree and optional
  Kernel reflection hooks. Large-history reflection tests reject non-Kernel
  or mismatched definitions. Real native Provider traces remain unverified.
- [x] **B06 · Computer.** Manager owns local operations. Local environment
  tests cover configuration and shutdown in both modes and stream cancellation.
  QA enrollment and isolated browser operations passed locally. Deployment remains open.
- [x] **B07 · Gateway.** Route Embedded downloads, counts, Computer operations
  and subscriptions through Gateway. JSON-RPC changes and Timeline events
  identify the target subscription. Local tests cover Desktop enrollment,
  private window display and Relay request and media dispatch. Real Cloud QA
  login worked on Web and Electron. Installed clients and remote human input remain open.

### Phase 4 — Remove dead structures and prevent regressions

- [x] **B08 · Managed Talo and Channel retirement.** Remove hosted stop/sleep
  fences and messaging integration, including configuration, source identities
  and docs. Retain personal Computer routing, shared-home ownership, human
  browser control, IPC, tool output, credential backups and cancellation.
  Managed profile upgrade, retained credentials and protocol regeneration
  passed locally. Deployed profile upgrades and physical input remain open.
- [x] **B09 · Modules.** Check production dependency edges and source rules.
  The new guards include shared event contracts, Store and LLM boundaries,
  Service-private fields, Relay adaptation and callback-free Store Fork.
  Timeline consumes Store projections and notices. Source fixtures reject
  direct Automation implementation imports in the subscription core. The
  graph and source checks cover explicit edges and selected runtime patterns.
- [x] **R03, R06, R12, R13 · Local review.** Checked identity and provenance,
  background ownership, fixture isolation and active docs. The evidence table
  below separates source inspection from runtime and release checks.

### Phase 5 — Functional acceptance and merge gate

Run the matrix against the integrated commit, including negative cases and
restarts. Pair controlled fixtures with real entry points. Every box requires
evidence and any skip must be named.

Evidence below comes from local iterations at different revisions, including
`output/plan8/{plan8-12-full,finalsuite,b07-first}.log` and client package runs.
The second column lists exercised behavior. The third column names local ways
to extend or repeat it, including scripts under `talos-e2e/scripts/`. The last
column tracks remaining acceptance on the final build. The later UI pass used
a Cloud QA login, a local Connections service and an isolated test Computer.
Model replies in the UI pass came from a controlled local endpoint.

| Surface | Direct local evidence | Local follow-up | Unverified on the final build |
| --- | --- | --- | --- |
| [ ] Clients | Electron and Web signed in and read the same conversation. TUI controlled chat and embedded controls, HTTP/SSE and three user-action client cases passed. Isolated app-server stdio and WSS fixture, CLI Goal/Loop, SDK and UI package tests, targeted unsubscribe | Replay one Turn through direct HTTP/SSE, stdio, Embedded and Desktop with matching cursors and callback errors | Installed Web, Desktop, TUI and CLI parity, slow readers and reconnect across all transports |
| [ ] Deployment | Direct local operation without Cloud, Docker server browser and Linux Docker TUI installation passed in isolated cases. Server/desktop scheduler ownership, local CLI and shared-home lease contention tests | Start standalone Web and Server with no directory, run two CLI processes on the same isolated home | Docker deployment, platform startup and shared-volume lock behavior |
| [ ] Connections | QA registration, restart and reconnection, cross-client delivery, device revocation and sign-out passed. All eight multi-Computer cases passed. Local server, client and Relay Host E2E, delegated Desktop media, cross-account removal and re-enrollment tests | Use `multi_computer/` with local accounts to select one or All Computers, expire a lease and revoke registration during streaming | Live account switch, real network WSS reconnect, revocation and directory convergence |
| [ ] Agents | Web created and deleted a dedicated Agent. Desktop edited it, the SDK disabled and restored it, and the UI showed the access change. Catalog isolation, unique names, retirement on reload and per-Agent document roots | Create, edit, disable and delete two dedicated Agents sharing one Provider kind in a temporary home | Installed client CRUD, dedicated primary reload and real native target retirement |
| [ ] Sessions | Web Fork preserved both rounds on reload. Project navigation and history synchronized between clients. HTTP and Desktop mocked Session identity queries, scoped cache, close tests, public Fork and peer process exit recovery | Use `session_fork.py` and `session_ownership.py` for ordinary, Project, dedicated and child cases | Cross-client history, send/search/read/list, Fork, close, clear, delete and restart with real Providers |
| [ ] Turns | The Web UI interrupted a delayed reply and sent another Turn. HTTP cancellation and tool tests passed. Committed replay, isolated interruption, subscription cancellation and lag, queue priority and Dream usage replay | Use `model_protocol_fixture.py`, inject waiting input, retry, compaction, queue races and disconnect after a notice | Real streaming, cancellation during tools, provider usage reconciliation and recovery across clients |
| [ ] Providers | A saved model endpoint survived reopening. Local protocol, health and custom provider cases passed. Kernel persistence, controlled ACP discovery, cancellation and exact replay tests | Exercise model selection, unavailable binaries, missing credentials and cold restart with controlled executables | Live Kernel model, Codex, Claude, Pi and Antigravity, native restart and proof of cleanup |
| [ ] Workspace | Web and Desktop file tabs and previews passed, including a Desktop font environment rerun. Daily memory edits survived reload and search. Agent document isolation, resource authorization, bound worktree and system skill selection tests | Use `workspace_resources/`, `computer_workspace/`, temporary Git repositories and local object storage | Files, attachments, previews, FS/S3 permissions, external Git tools, memory and skill behavior in installed clients |
| [ ] Extensions | Electron toggled and restored Browser. Desktop MCP, controlled OAuth and output log scenarios passed. CLI plugin install ID and policy tests, mocked Web MCP credential form, three browser MCP entry points and denial checks | Use `plugin_fixture.py`, `plugin_cli.py` and `output_logs/` with local tools and a test callback endpoint | Live MCP/OAuth, real sandbox permissions, output logs and tracing through deployment |
| [ ] Automation | Web created and stopped a Loop with controlled tool calls. Desktop paused and resumed a job. Web and TUI entry scenarios passed before the incremental review. Local foreground Goal/Loop, pause/resume, separate stop process, Dream receipt replay and cancellation tests | Use `automation_{cli_acceptance,web,tui}.py` with a local model, interrupt or hand off the owner during settlement | Real scheduler timing, UI progress, native jobs and exactly-once settlement across process failure |
| [ ] Remote media | Web paused and resumed browser automation on the registered Computer. Isolated Desktop browser and MCP cases exercised real pages. No personal display was captured. Relayed desktop grants and RFB exchange, remote browser read, control reservation and release under both host policies, private window checks and logout teardown | Use `desktop-recovery.ts` and `browser-runtime/` with a local relay and throttled reader | Authorized Docker display input on real devices, remote browser tools, media flow control, preview URLs and teardown |
| [ ] Persistence | The same test Computer reconnected after a local service restart. SQL-backed session lifecycle and peer process recovery passed. Reopened SQLite and journal fairness, shared-home fencing, retained Fork prefix after retirement | Snapshot files before incompatible-store probes, kill processes around admission, rerun `session_ownership.py` | Clean install, byte-preserving rejection, real crashes, retained history and cleanup on shared user storage |

Use `just test -p <package>` with default, server and ACP feature combinations,
`just deps-check`, `just gen-app-protocol`, Rust formatting and Clippy,
`pnpm --dir talos-app check:repo`, type checking, package tests,
`python3.12 scripts/check_spec_registry.py` and Git whitespace checks.
Discover E2E cases with `just e2e --list` (92 at review). Record actual cases
run, environment, failures, retries and exclusions. Use isolated homes.
Require green CI for the pushed head, current main and a conflict-free PR.
Publishing and merging require explicit authorization.

## Execution record

The initial review reproduced F01 and F02 through isolated stdio and R10 with
the production SQL. With 257 eligible Sessions and the first 256 held, ten
sweeps selected zero new candidates. Some parallel tests required isolated
retries. One loopback HTTP test required the local proxy exclusion. The original
package runs did not establish end-to-end parity.

### Local integration after the review

All entries below refer to uncommitted changes on top of `1926edcaa`. Checked
items mean the specific local acceptance condition was exercised. The release
matrix and PR gate are independent. Recheck them against the exact published SHA.

| Item | Change and observed scope |
| --- | --- |
| F01 | Restored the public Session close route, generated callers, embedded and terminal paths. Close authorizes and pins the idle Session, evicts only its live handle and leaves durable state intact. Busy, foreign, failed, repeated and peer-isolation cases exercise the production entry. |
| F02 | The opt-in TypeScript integration test supplies `providerKind` and closes the actual app-server Session. It passed against an isolated home and local model fixture. |
| F03 | Against main `40c017337`, the RPC manifest, `schema/gateway_client.rs` and generated `gateway-client.ts` match byte for byte. The inventories match at 123 RPCs, 94 SDK HTTP mappings and 81 literal Axum paths. DTOs, adapter code and protocol compatibility differ. See the comparison below. |
| F04 | Existing terminal Sessions use their stored target. Only an explicit foreground owner can advance the selected Goal or Loop. SQL matches object kind and ID before the 128-receipt limit. A public CLI run reached a second real one-minute occurrence and a separate process stopped it by ID. A separate pause/resume run exposed delayed NoProgress settlement. The fix consumes pending receipts while paused and checks the latest Turn before changing status. The rerun returned complete with evidence for the resumed Goal. |
| R09 | Start and patch recheck an abandoned pre-admission marker under the home lease. A failed Kernel Clear or Retire can retry only the same operation with a matching reservation, failure ID and cursor, then require Provider confirmation. Dream cancellation keeps the lease until settlement. Simulated restarts recreate runtime components over the same home. |
| R01 | Proposed settings and placement are checked before committing settings. A conflict on a bound ACP checkout must preserve the original selection. Successful Git work retains its receipt if the final settings comparison fails. |
| R10 | The bounded scan advances past held and failed rows. A 257-Session test reopened the SQLite database and log directory, then checked wraparound and exactly-once settlement. |
| R08, R07, R02 | Live attachment publishes one pair of weak references and rejects repeats. Host startup validates cache inputs and unwinds late failures. Final stdio shutdown preserves the first drain error. Successful retired drains release their records without an explicit wait. Failures remain available for retry. |
| R04, R05 | Sessions and Turns share a single owner and peer record. Only fixtures can override it. Public queue, history and automation reads must avoid mutation. Recovery belongs to Turns and authorized maintenance. |
| B01 | Service access binds both attachment reads and tool image writes to the stored owner after checking namespace, workspace, Provider and Agent. The host installs the resolver. |
| B02 | Host schedules Dream. Service `sessions/dream.rs` checks the stored, non-child Kernel binding and holds the idle lease through receipt lookup, formation and acknowledgement. Store persists consumption and usage. |
| B03 | Access no longer creates Projects or resolves a Harness. Local tests cover Project owner isolation, a foreign Computer and a disabled Agent. |
| B04 | Automation delegates dispatch and durable outcomes to Turns. Local tests exercise a second Loop occurrence, scope isolation, reauthorization and Timeline invalidation during admission. |
| B05 | Host `assembly/hooks.rs` installs worktree, browser and optional Kernel memory hooks through the binder. Service checks Provider identity before reflection. Agents retains definition and retirement decisions. |
| B06 | Local environment tests check management and execution lifecycles, including shutdown during a Worktree stream. |
| B07 | Gateway projects Timeline and change subscriptions. The Rust and TypeScript HTTP clients forward explicit close options. Desktop forwards the Turn filter and preserves callback errors before completion. The 453-test selection in `b07-first.log` excludes the native and unknown cleanup regression. |
| B08 | The messaging integration and its typed settings were removed from the workspace and shipped profiles. Upgrade fixtures compare the full original backup and all supported settings and check that token values stay out of reports. |
| B09 | `just deps-check` includes direct production edges and source rules. Python fixtures catch inverse dependencies, private access, callbacks into Service and Relay request handling in Host. Rust visibility protects private Turns fields beyond the source scan's explicit receivers and simple aliases. |

**Runtime ownership.** The former Store Fork entry awaited a business
Future supplied by Service. `turns/recovery.rs` now obtains a prepared Fork
from Store, invokes native preparation through the private Harness and then
commits the prepared Store operation. A Store signature that accepts a
business Future or callback would reverse the runtime dependency despite a
clean Cargo graph. Keep the source regression cases alongside the crate checks.

**Open recovery limit.** Never release an unconfirmed native cleanup on the
strength of an empty cache after restart. ACP cold close cannot prove the old
native process stopped. A Dream with no terminal confirmation or a failure
without a verifiable operation also remains fenced. R09 remains open until
there is a safe confirmation path and restart evidence for these cases.


### F03 contract and test comparison

- The generated JSON schema and TypeScript DTO files changed. Session list
  filters use `providerKind` and `boundAgentId`. Get and list responses include
  the Provider and optional bound Agent without `includeAgentIdentity`.
  Ordinary first Turn selection uses `providerKind`. Subagent snapshots,
  spawn and send results also distinguish the two identities. Desktop connection
  fields use the Connections endpoint and trust names. The acceptance target
  is simultaneous support in current clients and adapters.
- The latest `schema.rs` adds three export calls for JSON-RPC notifications.
  `SubscribedActiveTurnChanged`, `SubscribedMessageQueueChanged` and
  `SubscribedAutomationChanged` pair the original payload with `subscriptionId`.
  Both the JSON schema and generated TypeScript reflect this change. After
  removing the messaging source, two successive generations matched across
  nine TypeScript files and the JSON schema.
- `web/src/shared/api/session-agent-identity.test.tsx` replaces the removed
  opt-in metadata tests with ordinary and dedicated reads over both mocked HTTP
  and Desktop IPC. It verifies the request, result and Computer-scoped cache.
  Desktop list filters are covered in `desktop-client.session-patch.test.ts`.
- A name comparison of 1,187 Rust tests in Service, talos-base, Gateway and
  TUI initially found 33 names absent across the tree
  (`output/plan8/f03-test-names.tsv`). This includes renamed tests and removed
  Coordinator fixtures. Current coverage includes disabled Agent rejection,
  retained bindings and history across restart, deletion and Fork, pure idle
  Goal reads and unavailable execution rejection. The former title latch
  assertion was missing. It is restored through a live Service Turn in
  `runtime_schedules_title_after_commit_without_a_server_request`. The title
  model checks durable settlement before blocking. The test checks that the
  stream has already drained, then releases the model and checks one delivery.
- Of six removed Gateway tests, the former startup stub provided no operation
  assertion. Relay route failure now also checks a missing mandatory route
  before releasing 2xx. Relay handshake and protocol tests cover a single
  version. Four mixed v1/v2 negotiation cases retired intentionally under
  the pre-launch Connections decision. Unsupported versions fail closed
  with a diagnostic that omits tokens. Local Relay Host tests exercised
  request exchange, response route registration, both streaming windows,
  owner checks and bidirectional media. Server and Desktop route tests
  exercised preview forwarding with and without Origin.
- Three TUI scan cases moved to ownership checks for interactive, exec and
  foreground commands. Two quit cases now cover shutdown state and completion.
  `quit_closes_the_idle_session_before_shutdown_even_when_close_fails` checks
  the restored operation. No generic terminal background scan is expected.
  The renamed subagent send acknowledgement test checks the unbound case.

### Static follow-up

| Item | Inspected contract | Remaining verification |
| --- | --- | --- |
| R03 | `common/types/src/subagent.rs` separates Provider and bound Agent. Kernel execution carries both. Compaction and Dream use `MemoryProducer::Provider`. Memory ports distinguish `provider/<kind>` and `user:<id>`. | Inspect persisted provenance across real model, external Agent and manual edits. |
| R06 | `application_runtime.rs` separates host maintenance and Session automation flags. Desktop and Server opt in. `assembly/host.rs` retains and stops the scanner. The role test passed locally. | Exercise process death and handoff with concurrent foreground and background owners. |
| R12 | Turns fixture constructors in `turns/context.rs` require tests or test support. Gateway enables the fixtures as a dev dependency. Kernel persistence fixtures are test modules. | Recheck default and feature-specific release builds and dependency edges on the final tree. |
| R13 | Reviewed current architecture and Rust module references for stale Gateway, scan and execution names. Historical plans retain the original terminology. | Recheck rendered navigation and external links before publication. |

### Client review and Neon follow-up

The local review album contains 90 Electron and 76 Web screenshots, including
nine from separate isolated E2E cases. It distinguishes page inspection,
exercised operations, controlled replies, SDK checks and failures. A shared
renderer output collision was retested with isolated bundles. After revoking
the new test Computer its local detail pane still displayed a lookup error.
The directory and lease cleared. This UI issue predates the candidate.
No personal browser or native desktop was shared.

The case ledger and the album cover different builds. The 12 release rows
remain open pending verification on a single final build. The later 16-package
run was interrupted after 867 of 1,674 tests, with 851 passes and 16 reported
failures including interrupted cases. It cannot establish acceptance. The
Cloud retry case passed again in focused groups of 33 and 55. The earlier
broad failure still lacks a confirmed cause. All three Relay stream tests
passed for early reader drop, credit and sequence checks, and sibling isolation.

| Review | Finding and disposition |
| --- | --- |
| Neon full 1 | Lock ordering between Computer admission, Automation mutations and pending dispatch needs concurrent regression coverage. |
| Neon full 2 | Kernel send used routing-only records and compared product ownership to workspace identity. Resolve saved settings and local roots, check both identities, and use the retained namespace for worktree queries. The first test exposed the latter failure on claimed Sessions. Recheck ordinary and claimed targets plus foreign owner and namespace denial. |
| Neon full 3 | Dedicated conversations require an exact durable Agent binding. Missing or inconsistent rows can lose identity. The general claim about ordinary TUI entry was not reproduced. Two fixtures created conversations before their required Agent records and needed correction. |
| Neon full 4 | Explicit Goal and Loop retries now resolve authorized settings before activation. Both passed replay and cross-user rejection checks. |
| Neon delta 1–3 | Foreground error reporting and retention, terminal responsiveness during dispatch and arming queued commands require focused TUI checks. A non-embedded client has no execution authority. The latter is a boundary note outside the current embedded entry path. |
| Neon delta 4 | Restored standalone native-engine imports. The standalone checks passed. |
| Neon delta scope | The incremental review found no additional material Relay, SessionGate or Dream issue. It did not prove recovery of unconfirmed resources. |

### Verification notes

The earlier integration checks use logs under `output/plan8/`. Counts from
overlapping runs are separate.

- The first 15-package run (`relay-full15.log`) passed 1,642 of 1,645
  executed tests. Kernel live input timed out waiting for settlement,
  deletion of a retired Agent's Session could not confirm idle execution,
  and an unresponsive cleanup held the Computer lock past the request.
  The maintenance fix keeps Session ownership while releasing the Computer
  lock on Delete timeout or Clear cancellation. The focused rerun passed
  144 of 144 (`final-focused.log`). All three cases also passed on the
  subsequent broad run.
- The next 15-package run (`final-full15.log`) passed 1,644 of 1,645
  executed tests. `account_maintenance_reuses_auth_context_and_records_owned_lifetime`
  exceeded its seven-second deadline while awaiting the five-second Cloud
  retry. Two isolated runs with the same features and deadline passed
  (`cloud-1.log` at 26.597 s and `cloud-2.log` at 26.125 s). The retry
  took about 5.02 s in isolation. The broad-run timeout remains unexplained
  and no single broad run passed every test.
  The three skipped WebSocket tests passed separately against the
  local model (`final-wss.log`). The foreground Goal and Loop scenario
  passed (`final-cli.log`). The optional TypeScript stdio integration
  passed separately against a rebuilt app-server (`final-stdio.log`).
- After the Store projection and maintenance changes, `final-clear-e2e.log`
  records isolated runs against rebuilt binaries. `ownership.TBm3Dx`
  confirmed concurrent reads, same-Session exclusion, independent progress,
  idle Loop stop and continuation after killing the owner. `scopes.KJAgQ4`
  checked two Session subscriptions and a Turn subscription, exact
  unsubscribe and terminal delivery. `fork.o167La` checked source retirement,
  child continuation, idempotency and view reconstruction. `cli.bGgNNl`
  covered nested subagents, stale checkpoints, unattended waiting, failure,
  completion, permission scope, replay and process termination.
- `browser-mcp.xi0NYX` exercised the `--browser-mcp` entry of `talos`,
  `talos-server` and `app-server` with isolated homes and invalid product
  configuration. Each initialized the ten-tool catalog without private
  fields, rejected unauthorized and forged calls and exited on EOF without
  product startup. All 15 controlled driver lifecycle tests passed.
  Electron with Chrome, real browser tool calls on a page and deployed
  Docker displays remain untested.
- Desktop enrollment, local alias and actor checks, and
  `server_and_desktop_hosts_register_routes_and_handle_preview_with_and_without_origin`
  passed. A second Desktop client reached a simulated Docker display through
  the local Relay under both SharedServer and PersonalDesktop policies.
  Tests exercised authorized viewing, RFB exchange, browser Read,
  TakeControl reservation and ReleaseControl. Public OpenLocal was rejected.
  Only Desktop IPC may show the local window. Browser tool authorization
  still depends on the target's capabilities and trusted invocation identity.
  The tests did not inject physical input or share a native host screen.

- Frontend results after protocol regeneration are in
  `output/plan8/lifecycle-checks/`. The repository check, lint and typecheck
  passed. Web passed 1,278 tests, Desktop 183, SDK core 124, SDK browser 18
  and SDK app-server 36. The total is 1,639 passes with one opt-in stdio
  case skipped. Two Web tests exceeded five seconds during concurrent Rust
  work. Both passed with the same timeouts and assertions in the full Web
  rerun with three workers.
- Public stdio checks initially missed the peer's idle Loop stop
  (`ownership.AZGGWn`) and duplicated a local invalidation (`scopes.7xPvfX`).
  Later runs `ownership.GnXm9H` and `scopes.XDkHY8` passed same-home owner
  contention, independent Session progress, post-exit continuation, idle
  Loop observation, two subscriptions, targeted cancellation and terminal
  delivery without duplicates. The rebuilt binaries passed these checks again.
  The separate Fork scenario `fork.9sTpZs` verified inherited history,
  retirement, child continuation, retry identity and view reconstruction.
- After moving Relay and adding Timeline checks, `final-deps.log` records
  the combined dependency check, four passing Python fixture groups and
  the production source scan. Cargo rules and source scans have different scope.
  Formatting passed (`final-fmt.log`), as did 15-package Clippy with all
  targets, no dependencies and warnings denied (`final-clippy.log`).
  All ten generated files matched their checksums (`final-gen.log`).

### Earlier verification rounds

- A 12-package iteration (`plan8-12-full.log`) passed 1,445 tests, failed
  `timeline_captures_loop_changes_during_subscription_and_admission` and
  `cancelling_full_progress_buffer_preserves_a_complete_replayable_journal`,
  and skipped three. Both passed in `plan8-quick.log` (74 passed, 485 excluded),
  along with the restored title latch and native/unknown cleanup rejection.
  This focused rerun does not replace a broad rerun.
- `b09-deps2.log` records the Python fixtures, source scan and Cargo checks.
  Client package results below count opt-in stdio separately.


The earlier 12-package suite used this command from the integration root.

```sh
just test -p talos-base -p talos-service -p talos-store -p talos-app-server \
  -p talos-app-protocol -p talos-gateway -p talos-gateway-http -p talos-tui \
  -p talos-sdk -p talos-sdk-embedded -p talos-types -p agent-protocol \
  --features talos-base/acp,talos-base/server --test-threads 8
```

- The first 35-test run covered close, startup, teardown, settings and scanner
  changes. A subsequent 12-test run covered focused retirement, foreground and
  same-home recovery cases. These selections overlap.
- The broad local run used Nextest through `just test` with 12 Rust packages,
  six threads and `talos-base/acp,talos-base/server`. It passed 1,435 tests
  with three opt-in cases skipped. One passing desktop-host cancellation test
  was flagged LEAK. The initial concurrent attempt was interrupted and does
  not count as a pass. The broad result precedes the final Goal fix, explicit
  Dream cancellation parameter, resource authorization move and test regrouping.
- After integration, Clippy with all targets and warnings denied passed on
  those packages. Type generation still prints ts-rs serde attribute notices.
  The dependency check, protocol regeneration, frontend repository checks and
  type checks passed. Desktop IPC, Web client and three SDK packages passed
  200 tests. The optional stdio integration passed separately against a rebuilt
  app-server, temporary home and controlled local model.
- For a reproducible run, use isolated homes and exclude loopback addresses
  from the HTTP proxy. Keep CI, deployed entry paths, real native clients,
  platform-specific checks and all unrun E2E cases outstanding.
- The next focused build passed 108 tests, including the delayed Goal receipt,
  Dream cancellation, resource ownership and desktop-host cancellation. The LEAK
  flag did not recur in that run. The three opt-in WSS tests passed separately
  using a local model fixture, including owner shutdown and interruption.
  The public CLI scenario passed Goal start, pause, resume and completion,
  two timed Loop occurrences, exact-ID Stop and model-requested Stop.
- A second broad run passed 1,436 tests with no leak report. It included
  the regression for delayed Goal settlement and the resource policy move.
  Three fixture-only tests were excluded by default. This build preceded the
  final automation entry change.
- The final automation entry shares command validation with the test harness.
  Turns rejects resource requests after shutdown and from management-only hosts.
  The command facade no longer reads `turns.core`. The remaining B04 accesses
  in the implementation still require separate work. All-target Clippy passed
  again and the rebuilt CLI passed the foreground scenario again.
- After the final automation entry change, all 138 selected Nextest cases
  passed. Separate runs passed all three WSS tests with a controlled local
  fixture and the TypeScript SDK stdio integration test. These results cover
  the later build and are counted separately from the 1,436-test run above.
