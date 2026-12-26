# Spec 056 cleanup plan 8 — Single-node execution and storage boundaries

[Design](design.md) · [PR #347](https://github.com/apilots/talos/pull/347) · [Previous F01–F04, R01–R13 and B01–B09 evidence](https://github.com/apilots/talos/blob/9937c10120838b767e4fa4d182379f36ef81ec54/spec/refactor-056-server-worker-boundary/cleanup-plan8.md)

**Local integration in progress. Merge on hold.** This pass starts at
`9937c1012`, which includes main through `f5d0eb126` (#352). The earlier record
covers multiple builds. Its completed items establish regression expectations.
This checklist supersedes the earlier work order. The owner has paused CI
monitoring and requested local work. Publication and merge are separate decisions.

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

## Incremental work order

The distributed Worker transport is gone. The remaining local detours are
observable in the application at the baseline. Resolve them in these batches.
Keep the same client contract across the direct, relayed and embedded paths.

| ID | Priority | Origin and change | Required evidence |
| --- | --- | --- | --- |
| D01 | Blocker | R05 / B06. Remove the environment-first and Store-fallback readers in timeline/positions.rs and timeline/events.rs. Inject the local reader at assembly. | One authorized Store path for generations, pages, replay and live backfill. Reject stale cursors and foreign sessions. A read cannot recover or mutate a Turn. |
| D02 | Blocker | New. Remove persistence forwarding for timeline, history, replay and profile from NodeEnvironment, LocalEnvironment and Manager. Keep the configuration fence, cancellation, native operations and lifecycle at their owners. | Profile usage and retention, command replay, reconnect and terminal delivery pass with no management dependency for local storage. No second database owner. |
| D03 | Blocker | New. Replace the 25-field SessionTimelineRequest and empty ProfileRequest with typed operations at the appropriate layer. Separate reads from notices and delivery mutations. Remove redundant in-process JSON and mirrored records where the boundary permits it. | Invalid operation combinations cannot be expressed. History, pending effects, acknowledgements, sequence order and retention keep their transaction and authorization checks. SQL serialization stays in Store. |
| D04 | Blocker | R04 / B04. Delete the constant remote flag, unused imported column and always-empty BoundSession.owner. Remove the associated service arguments, predicates, Store rows and fixture branches from fresh-schema creation through scheduling. | Owner, actor, workspace, Agent binding and same-home process fencing still reject mismatches. Check Goal and Loop startup, queue, retry, peer exclusion and reopen. Keep coordinator_id when it identifies the local host. |
| D05 | Blocker | New. Delete routing_record, which invents a complete SessionRecord from SessionBinding. Keep a narrow identity projection for routing. Read persisted settings wherever callers consume them. | Non-default model, permission, directory and environment survive read, send, retry and restart. Preserve ordinary, dedicated, child and Fork semantics and access checks. |
| D06 | High | New. Remove three identical zero-Computer Agent query tests, one duplicate layout body and a covered regular-owner read. Strengthen the invalid Turn test. | The surviving cases still exercise the network guard, inert layout, actual three-region layout and owner read/write. Invalid input fails for its documented reason. Admin and disabled-auth cases remain. |
| D07 | High | New. Reduce repeated setup for subagent control, timeline delivery, invalid configuration, Agent recovery and Relay. Keep fixtures inside their crate. Isolate temporary homes. | Keep independent recovery, ownership, deletion, protocol, policy and replay assertions. No test-only production dependencies or home pollution. Separate low-value matches from true duplicates. |
| D08 | High | B09. Enforce dependency direction for storage and event reads. Audit same-named failure, automation and plugin types by caller, data ownership and serialization. | Guard the removed edge with failing and passing examples. No blanket ban on domain projections or distinct provider, config and public wire contracts. Verify no direct Store or Agent access from Gateway handlers. |
| D09 | High | F01–F04 / R09. Preserve lifecycle safety and the client attachment fixes through integration. | Cover new and resumed Sessions, unsupported-model feedback, picker and mixed-file replay. No automatic release of unknown cleanup after restart. Keep the required owner proof for native and Dream cleanup. |
| D10 | Release | Incremental review and local acceptance. | Record base, candidate, checks, exclusions and disposition. Recheck only changed commits and affected callers in independent AGY Neon High reviews. Keep CI and release status distinct from local outcomes. |

### Execution sequence

1. Run D01–D03, D04–D05 and D06–D07 in independent worktrees. The Timeline owner also handles the delivery fixture. Integrate shared files once at the main worktree.
2. Apply D08 to the integrated production interfaces. Keep corrections with the writer responsible for that scope. Review each new diff against its last reviewed commit and check merge resolutions separately.
3. Run D09–D10 on the assembled code. Update the evidence ledger for every change that affects a previous result. Keep uncertain cleanup fenced even if it blocks a new operation. R09 remains open for cases with no resource-owner proof.
4. Stop at a locally verified candidate. Resume remote checks only when requested. Wait for explicit authorization before merging into main.

### Acceptance across twelve surfaces

| Surface | Preserved behavior and regression focus |
| --- | --- |
| Clients | Web, Desktop, TUI, CLI, SDK, embedded and stdio. Preserve typed stream termination, cancellation, ID routing, close and resume. |
| Deployment | Standalone operation, app-server, packaged Web root and Connections. Keep test providers out of production builds. |
| Connections | Cloud login, registration, reconnect, disable and revocation. Same Gateway behavior for local HTTP, WSS Relay and app-server. No hosted Talo or messaging Channel. |
| Agents | Registration, catalog, enable and retire, reserved conversation, owner isolation, recovery and name reservations. |
| Sessions | Ordinary and dedicated creation, child addressing, project settings, worktree, authorized tools, search, send, Fork and clear/delete. |
| Turns | Concurrent admission, replay, resume, cancel, settlement, cursor expiration, subscription closure, lag, ordering and duplicate prevention. |
| Providers | Kernel, ACP, native binding invalidation, mock boundaries, model permissions, PNG, JPEG, PDF and UTF-8 file handling. Enforce size and media policies. |
| Workspace | Files, preview, worktrees, Git, memory, Dream and documents. Preserve access and restart behavior. |
| Extensions | MCP, OAuth, skills, plugins, resource authorization and cleanup. |
| Automation | Scheduler role, foreground progress, Goal and Loop, actor reauthorization, receipts, peer notifications and process isolation. |
| Remote media | Browser tools and remote desktop access, opaque route registration, flow control, teardown and policy checks. |
| Persistence | New schema, read-only rejection of incompatible state, history generation, pending receipts, restart and shared-home fencing. |

### Evidence ledger

- The baseline includes fixes for SDK termination boxing, mixed clipboard files, text-file validation and attachment availability. The prior check observed the native macOS picker and exercised Web and Desktop file delivery against a controlled endpoint. It did not identify the exact state of an older installed session.
- Earlier local runs covered 91 of 92 E2E scenarios across several revisions. The privileged Linux case was left to CI. Retain these as historical evidence only. The earlier 1,682 Rust tests also predate this pass.
- Use isolated temporary homes and test stores. Run affected `just test -p <package>` suites, feature variants as needed, `just fmt-check`, `just deps-check`, `just clippy --locked --all-targets`, frontend repository checks and affected tests. Verify generated contracts, spec registry and Git whitespace. Retain hooks.
- The release gate still requires fresh CI on the final published head, review of the screenshots and explicit maintainer approval.

## Current local results

Pending integration. No previous green run closes a new item.
