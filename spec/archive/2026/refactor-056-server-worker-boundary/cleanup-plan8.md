# Spec 056 cleanup plan 8 — Single-node execution and storage boundaries

[Design](design.md) · [PR #347](https://github.com/apilots/talos/pull/347) · [Previous F01–F04, R01–R13 and B01–B09 evidence](https://github.com/apilots/talos/blob/9937c10120838b767e4fa4d182379f36ef81ec54/spec/refactor-056-server-worker-boundary/cleanup-plan8.md)

**PR validation in progress. Merge on hold.** This pass starts at
`9937c1012`, which includes main through `f5d0eb126` (#352). The earlier record
covers multiple builds. Its completed items establish regression expectations.
This checklist supersedes the earlier work order. PR validation resumed
at `1235f087e`. Publication and merge are separate decisions.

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
3. Run D09–D10 on the assembled code. Update the evidence ledger for every change that affects a previous result. Keep uncertain cleanup fenced even if it blocks a new operation. Test rejection when resource-owner proof is unavailable.
4. Run CI on the reviewed PR head. Wait for explicit authorization before merging into main.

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

Local integration includes main through `ddbf56afc` (#353), incorporated at
`a53014d58`. It changes the isolated test infrastructure. The original
baseline for this worklist was `9937c1012`.

| Scope | Local disposition |
| --- | --- |
| D01–D03 | `3ddf642ec` sends authorized journal queries directly from Service to Store. Typed position filters, delivery reads, acknowledgement mutations and notices replace the generic request. `e5f393d4d` restores saved history identity after Agent removal and rejects missing journal capabilities. `16cc91dc5` restores in-flight cancellation on host shutdown. A journal-only reader needs no running Provider. |
| D04–D05 | `64073f9f1` removes obsolete flags and the empty gate owner. `677fb606c` uses SessionBinding for identity and reloads SessionRecord to resolve persisted settings. It checks the authorized identity again before use. |
| D06–D07 | `a07853441`, `c3f05de95`, `3ddf642ec` and `a9ca22cf4` consolidate duplicate assertions and shared setup. Retain distinct Host retirement, Service recovery, authorization, invalid-input, ordering and delivery coverage. |
| D08 | `de92bc66d` guards Timeline storage access. `5aae3e275` drops a terminal error wrapper and `db75451ce` replaces internal Automation request envelopes with local operations. Keep public error contracts and separate plugin preparation and durable installation identities. |
| D09 | `3621475f5` makes unknown attachment support visible while preserving plain text. Unconfirmed native and Dream cleanup stays fenced. The recovery rules below govern confirmed and unknown outcomes. |

### Independent incremental review

Each AGY Neon High pass used a detached snapshot and inspected the indicated
diff plus directly relevant callers. The controller checked findings against the
integrated code. The ranges below exclude unrelated upstream work.

| Exclusive base → inclusive tip | Scope and follow-up |
| --- | --- |
| `528216930 → 9937c1012` | Six PR commits and merge resolution, excluding #352. The early paste issue led to `3621475f5`. |
| `9937c1012 → 64073f9f1` | Relay fixture, planning, duplicate tests and schema cleanup. No actionable finding. |
| `64073f9f1 → 3ddf642ec` | Journal access. Follow up on shutdown, replay scope, history identity and the missing-reader test path. |
| `3ddf642ec → db75451ce` | Attachment feedback, boundary checks, test fixtures and protocol cleanup. Follow up on stale feedback, send assertions and inferred environment calls. |
| `a53014d58 → 677fb606c` | Retirement retry and read-only fallback coverage. Two integration failures reproduced the retry regression. `ec69a3cfe` resolves the tree from its binding, loading settings only for populated projections. |
| `677fb606c → 16cc91dc5` | Check shutdown through the real Host, cancel subscription and state reads, and avoid a split history authorization snapshot. `382af9511` checks saved identity in the same transaction as event and payload reads. Writes retain exact identity checks. |
| `16cc91dc5 → c68ba74e6` | `b3f8f47c6` fixes feedback lifetime and the first set of inferred calls. `c68ba74e6` rejects wrong workspaces and incomplete history IDs. A follow-up found a blank Agent ID matching SQL NULL in replay and two uncovered Service accessors. |
| `c68ba74e6 → ec69a3cfe` | No production defect found in history authorization or deletion retry. The gate test needed to detect lookup before locking. |
| `ec69a3cfe → b8ff634c5` | `b1f13ef53` guards inferred environment access. `1bb0fa014` binds live reads to Host shutdown. `b8ff634c5` checks exact Agent identity, including pending admission. Review found a cancellation that could surface as Lagged. |
| `b8ff634c5 → 6cdbb3807` | `dd368a44f` tests both read queues against a changed binding. `6cdbb3807` gives shutdown priority while preserving fairness among live event sources. No reproducible regression found in the final two commits. |

### Verification by revision

- The initial 18-package Nextest run at `16cc91dc5` passed 1,685 of 1,687
  selected tests. Both failures returned SessionNotFound during cleanup after
  retirement. The two reproductions cover a failed clear followed by a failed
  delete and a timed-out retirement. Both passed after `ec69a3cfe`.
- Store passed 138 tests after the replay fixes. The cancellation change
  passed 61 Service cases and the ACP Host lifecycle case, including a blocked
  journal read, shutdown, management-only reads and an offline reopen.
- Frontend tree `b3f8f47c6` passed `pnpm ci:frontend-app`, including
  `pnpm --dir talos-app check:repo`, type checks, lint, builds and 1,646 tests.
  The optional stdio test passed separately with the isolated model.
  The first run timed out on a long-turn history case. The rerun kept the
  original test timeout. No subsequent commit changed Web or Desktop.
- The initial isolated Rust binaries at `16cc91dc5` passed session lifecycle,
  HTTP/SSE messages, running Turn, local model input, multi-transport Automation
  and Web Automation. The Web case checked PNG, PDF, JPEG and UTF-8 attachments
  at the model boundary and after reopening history.
  CLI, app-server, embedded, three opt-in WSS cases and restart passed.
  TUI passed after moving its temporary workspace outside the enclosing Git
  checkout. This avoided discovering the parent repository.
- The product snapshot at `b8ff634c5` passed fresh E2E runs for Session
  lifecycle, HTTP/SSE, running Turn and Web Automation. These covered one
  acceptance on request retry, all four mixed attachments after reopen, and
  a long conversation with 3,000 steps and 6,003 messages. The model endpoint
  was controlled locally. The test did not use a production Cloud account.
- The Python suites passed 223 checks across repository, workflow and E2E
  tooling. The inferred environment guard also passed new negative examples
  and a scan of production Service sources. The regenerated app-server schema
  and TypeScript contracts matched the tracked artifacts.
- At `b8ff634c5` the 18-package Nextest run passed all 1,691 selected
  tests across 22 binaries, including both retirement regressions. The three
  opt-in tests were excluded from this count. Workspace formatting,
  dependency checks, `just clippy --locked --all-targets` and six builds passed.
- At `6cdbb3807` (tree `c3c74a071dd66fb9285cceafe792465afc6eee0c`), the
  two changed packages passed `just test -p talos-service -p talos-store`,
  677 selected and none skipped. This run overlaps the earlier run.
  Formatting, scoped Clippy, the Service boundary scan and its five tests
  passed. Both new queue-order tests failed on the old ordering. The new
  subscription test reproduced Lagged before the fix. The corrected code
  preserves real Lagged and reports ServerShutdown on host cancellation.
- The Gateway manifests have no production dependency on the business Store,
  Agent harness or concrete Agent providers. Embedded delegates to Gateway.
  The inferred-call guard uses source patterns and cannot prove every Rust type relationship.

### R09 recovery rules and PR acceptance

A cleanup receipt proves resource release only. The operation result, journal
cursor and product commit remain separate facts. Service owns this distinction.

- Save the pending marker before dispatch. Only the original reservation can
  record settlement. Match operation ID, Session, user, workspace, Provider,
  optional Agent, cursor and active Turn. Reject stale or duplicated receipts.
- Native Clear requires confirmed Clear. Retire requires Clear followed by
  Close. With a matching receipt, resume the outstanding journal transaction
  under the home lease without calling the Provider again. Preserve the live
  target check for Clear. Retire can finish without a removed Provider after
  the original cursor or an already committed retirement has been verified.
- Dream records usage before returning. Recover the recorded outcome independently
  of resource cleanup. A failed formation cannot become a successful result
  by virtue of the cleanup receipt. Reopening must not repeat the model call.
- Partial retirement, failed receipt persistence, unidentified operations or
  unconfirmed resource release remain blocked. A cold cache, timeout or
  process restart cannot establish release. No automatic override is provided.

The `d1b12dd80` recovery changes passed 543 Service tests at four test threads.
One Automation test exceeded its existing timeout at higher concurrency.
Local ACP fixtures exercised the Codex adapter and runtime restart. The 48
selected Host and 20 transport and ACP checks passed. Abrupt process-exit
tests used an instrumented Provider and a real journal. They did not kill
a production ACP process.

At `1235f087e`, official Cloud device authorization used an isolated local
Connections service and a local Server. Registration, advancing heartbeats,
Connections restart, routed GET/PUT/GET, Server restart with the same node
and a final routed read succeeded. The run revoked its node and signed out.
The first attempt to write a memory document failed. The successful round
used the identity document. It establishes Relay read/write and persistence,
without claiming a successful Cloud memory edit.

The follow-up in `f5b06d8a6` verifies that a confirmed release survives
interruption after successful, failed and cancelled Dream calls. Explicit
cleanup uncertainty remains fenced. All 543 Service tests passed on this
revision. The abrupt-exit cases verified one usage record after reopening.

### Desktop and shared Web client

The initial macOS Electron run used the app-server from `1235f087e`, a local
controlled model, isolated homes and an isolated credential store. Both new
and existing chats opened the native picker and supported cancellation.
Separate automated file selection verified PNG and text file bytes, send
and reloaded history. Screenshots distinguish hands-on interaction, page
inspection and fault injection. External search and third-party account
integrations were not exercised by this offline client.

Repeated subscription termination exposed a live Turn with no recovery
controls. The client now keeps observation status separate from execution.
Four consecutive failures expose the controls. Opening a subscription alone
does not reset this count. A new event or a stable connection resets it.
Settling the Turn clears stale retry metadata while retaining a real error.
The Service remains authoritative for the outcome. No retry is submitted
automatically. The Electron run verified reconnect, manual refresh, stop and
explicit retry in light and dark modes across wide and compact windows.
The automatic path submitted one model request. Explicit retry added one.
The final client change passed 390 chat tests.

The first Turn showed refresh and stop in the injected interruption.
The explicit retry case used an existing Session. In the later checks, 548
frames of repeated disconnections retained the controls. Successful stop
cleared the panel. An injected stop failure retained the error. The 102
grouped screenshots and build fingerprints are kept with the local evidence.

### CI feature ownership

The first remote run at `1235f087e` failed the Server quality job because the
matrix still requested the removed `acp` feature on `talos-service`. Keep
the standalone Service library check and build ACP on `talos-base`, the owner
of concrete Provider assembly. The default feature and standalone Server
matrix remain required. No compatibility feature was introduced.

### Remaining gates

The isolated Cloud round, Desktop round and Rust package runs used the
revisions stated above. No production deployment, installed-home migration
or release is part of this validation. The final PR checks and maintainer
review remain required before merge.
