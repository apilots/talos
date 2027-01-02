# Agent Provider and durable execution architecture

[Chinese](RUNTIME_ARCHITECTURE_zh.md)

## Ownership chain

```text
HTTP / app-server / Embedded / Relay HTTP adapter
    |
    v
Gateway -> TalosService
    |
    +-- Ordinary Provider Session (persists provider_kind; optional bound_agent_id = None)
    +-- Agent-dedicated primary Session (bound via agents.conversation_session_id)
    |
    v
Service turns/ (product commands, resource policy and DeliveryTracker)
    |
    v
talos-harness (SessionGate, queue and Subagent control)
    |
    v
Private invocation/ (DefaultAgentHarness<P> + StoreEventJournal)
    |
    v
AgentProvider SPI (wired in talos-base/src/assembly/ via RuntimeAgentFactory + ProviderBinder)
    |
    +-- Kernel -> LlmProviderRouter
    `-- ACP (Codex / Claude / Pi / Antigravity)
    |
    v
Agent progress + unique settlement
    |
    v
Execution journal commit (SqliteExecutionStore) -> read-only timeline/ (+ post-commit broadcast) -> SDK / client
```

`TalosService` is the product-facing facade. Protocol adapters enter through
concrete `Gateway` instead of constructing stores, Providers, or
harnesses directly. The Agent Kernel subsystem (`talos-agent-kernel`) is the
private execution engine used by `Kernel`; it is not the universal
implementation behind every Agent Provider.

Host manages the outbound Relay connection and its lease. The adapter in
`gateway/http/src/relay/` validates the request identity, projects product HTTP
and media operations, and streams responses. Desktop enrollment calls Gateway
for account operations. Only the local Desktop IPC adapter can request a private
browser launch. Service verifies the actor, alias and execution environment.
The general Browser operation rejects `OpenLocal` over HTTP and app-server.
This restriction applies to showing the local window. Authorized local and
remote sessions can use browser tools on the target Computer. For remote
viewing and human input, the target must expose a managed Docker display
with a working backend and media connector. Control handoff and release use
the target's control state and revision. A native host screen is never shared.

Each Computer (`talos-server`, `app-server`, or `talos` TUI) runs one
in-process `ExecutionRuntime` / `ExecutionHost` assembled in
`talos-base/src/assembly/` across direct HTTP/SSE, `talos-connections` outbound
WSS Relay, JSON-RPC stdio, and embedded library calls. `ExecutionCapabilities`
uses a typed `ExecutionMode` (`Bare`, `Management`, `ManagementJournal`, `Live`)
so non-live hosts never start Providers or create execution journal files, and
`ExecutionAttachment` enforces single attachment to `ExecutionHost`
(`ErrorCode::Conflict` on duplicate attach). Local and relayed paths share the
same `talos-store` catalog and execution journal (`SqliteExecutionStore`).

Harness and Service share that Store in one process. Harness commits execution
facts. Timeline positions reference those events by offset. Service refreshes
child discovery, verifies positions and acknowledges delivery against the same
Session generation. Only product notices have their own Timeline payload.

Service authorizes Session resources. Harness binds them to an invocation and
releases them with its guard. A child can inherit authorized file handles within
the same workspace without receiving the parent’s automation authority.

Base enables the Session scheduler on Server and Desktop. Service owns its
timer, running state and shutdown. It waits for an in-flight scan before
execution drains. Foreground commands can still advance their own automation.

## Multiple Agents and Agent Provider SPI

User Agents, Agent Providers, and LLM Providers are separate concepts:

```text
User Agent (AgentDefinition / bound_agent_id, bound one-way via agents.conversation_session_id)
    |
    +-- selects provider_kind + model_selection + workspace/permissions
    |
Agent Provider (AgentProviderKind + ProviderInstanceKey: Shared(kind) | Agent(agent_id))
    |
    +-- Kernel      -> LlmProviderRouter (upstream model API adapter)
    +-- Codex       -> ACP external Provider
    +-- Claude      -> ACP external Provider
    +-- Pi          -> ACP external Provider
    `-- Antigravity -> ACP external Provider
    |
    v
talos-base/src/assembly/ (RuntimeAgentFactory + &mut ProviderBinder)
    |
    v
AgentDefinitions / InstanceHarnesses -> DefaultAgentHarness<P> (private in talos-harness)
    |
    +-- Ordinary Session         -> ProviderInstanceKey::Shared(provider_kind)
    `-- Agent-dedicated Session  -> ProviderInstanceKey::Agent(bound_agent_id)
```

`sessions` persists **only** `provider_kind`; optional `bound_agent_id` is
derived read-only via `agents.conversation_session_id = COALESCE(sessions.tree_root_session_id, sessions.session_key)`.
The owning product service authorizes saved Agent and Workspace IDs, model
selection, permissions, and directory intent. Execution admission resolves the
effective Workspace and model before opening a Provider Session. The journal
retains the resolved model for command comparison. A historical product read can
use saved identity even after the Agent is retired; disabled or retired Agents
never fall back to a shared Provider instance.

Multiple `AgentDefinition` entries may target the same `AgentProviderKind` with
different identities, models, or typed Provider config. Host assembly lives in
`talos-base/src/assembly/`, where `DefinitionFactory` (`RuntimeAgentFactory`)
constructs concrete `Kernel` and ACP (`Codex`, `Claude`, `Pi`, `Antigravity`)
providers and binds them via `&mut ProviderBinder`. Assembly `hooks.rs` installs
worktree and browser hooks. Only Kernel receives the LLM-backed memory observer.
Service verifies the stored Provider and Agent identity before reflection.

### ACP process lifetime

Each cached Talos Session lazily starts its own ACP process and SDK connection.
Turns reuse that connection. A disconnect, cancellation or close affects only
that Session. A catalog lookup without a live attachment or an
`agentProvider/accountStatus` probe uses a temporary connection. After the read
finishes, the probe starts graceful drain inside its `RunTaskGroup` driver and
returns without waiting for slow adapter exit. Each provider instance allows up
to 4 concurrent background drains and falls back to inline shutdown when that
limit is saturated. Background cleanup errors are reported through
`talos_logging::report_error` without failing a completed read, and provider
shutdown waits for all draining probes to exit. Unix uses the SDK process group
and Windows uses a kill-on-close Job
Object with the SDK byte-stream transport.

The first authorized Agent Provider list read schedules model discovery for
available shared ACP providers in the current user and workspace. A `GuardTask`
coalesces identical selections and prefetches up to two catalogs concurrently.
A prefetch slot stays occupied until discovery completes, including when
refreshing an expired catalog. Prefetch sends no prompt, reads no accounts
and skips disabled model caches.

The Computer checks a five-minute Moka cache before reading a provider's JSON
model catalog. Both layers use the original `refreshedAt` timestamp and the
current `agent.acp.model_catalog_ttl_secs` (default 86400) to decide freshness.
Loading JSON never extends that deadline. The scope includes the provider
launch, state directory, user and workspace. Attached Sessions keep their live
options. Model discovery never queries account status.

`agentProvider/accountStatus` reads authentication, billing and quota separately.
Pi waits for current model routes before identifying its upstream services.
Moka expires fresh
account observations after `agent.acp.account_status_ttl_secs` (default 300).
A capacity-limited memory cache retains the last successful observation for
each scope. Account data never enters the JSON catalog. A successful empty
response replaces old cards. Sign-out clears old quota data, and authentication
or permission errors invalidate the cached account response.

A cold read waits for discovery. An expired nonempty model catalog or prior
account observation returns immediately while a provider-owned task refreshes
that scope. Concurrent requests share a probe even if Moka evicts its value.
A transient failure retains the prior observation and pauses automatic retries
for 30 seconds. Explicit `refresh: true` bypasses this delay and awaits a new
probe or an overlapping forced refresh, returning its result or error.
During a manual refresh, clients keep the previous values visible in the same
scope and replace them on success. A transient failure shows a retry action.
Zero disables reuse between requests for the corresponding setting. Reloaded
TTLs apply on the next request. Provider shutdown cancels outstanding refreshes.

For new Standard user chats without a project binding, clients may send an
explicit `prewarm: "draft"` or `prewarm: "leave"` intent hint on `model/list`.
Only opted-in providers (Codex and Claude) prewarm a workspace-root Standard
connection and native `session/new` after `agent.acp.prewarm_debounce_ms`
(default 300) and expire unused candidates after `agent.acp.prewarm_ttl_secs`
(default 30, zero disables prewarming). Each provider instance bounds concurrent
warming and retiring workers to 4, persists no Talos history or native binding
until atomic first-turn adoption, and reaps discarded or expired candidates
asynchronously under `RunTaskGroup` and provider shutdown supervision.

Each ACP Harness checks for eligible idle processes every 1–30 seconds
and releases the oldest first. `agent.acp.idle_timeout_secs` defaults to 1800 and
`agent.acp.max_idle_processes` defaults to 3. Zero in either field releases
eligible processes on the next sweep. The limit excludes active Turns,
pending user actions, Sessions with background work and Sessions without
reliable background or resume support. An attached V1 Session cannot report
a complete background snapshot and stays resident. For V2 the idle period
starts after Turn settlement and an explicit empty background snapshot.
Management reads do not renew it. A process without a native attachment can
also be released once replay and close barriers finish.

Idle release preserves the binding and the lightweight Harness handle. The
next Turn resumes the exact native Session. A failed resume is surfaced to
the caller. Explicit clear deletes the binding.

### Harness shutdown

`RetiredHarnesses` (`agents/retired.rs`) is the single shutdown owner for
retired instances across reload, `AgentDefinitions::delete`, and host shutdown,
deduplicating by `Arc::ptr_eq` and flipping a synchronous retired flag checked by
`execution_permit()`. Unified host shutdown (`talos-base::application_automation::shutdown_runtime_sequence`)
stops background reconciliation and Session automation scheduling, shuts down
`Automation`, calls `begin_execution_drain()`, stops active and retired
execution (`stop_execution`), drains `DeliveryTracker` (`drain_execution_delivery`),
closes `ConnectionsSession`, shuts down all execution resources and harnesses
without short-circuiting, and propagates errors.

Closing a product host detaches observation of independently hosted Computers at
observation wait boundaries; it does not interrupt their admitted Turns or invent
terminal events. In-flight admission, input and product transactions finish their
existing handoff, preserving source cursors, command identities and unapplied
business receipts. Completion during shutdown may settle accounting but cannot
dispatch another queued, Goal or Loop Turn.

## Kernel-backed Turn execution

The following flow is the built-in `Kernel` path. Other Providers
(`Codex`, `Claude`, `Pi`, `Antigravity`) may use different private backends, but
must return the same standardized Agent events, results, capabilities,
cancellation behavior, and continuation behavior.

```text
Client               Product Service              Execution / Harness / Provider
  |                         |                                  |
  |-- Turn request -------->| validate product policy           |
  |                         |-- authorized Turn -------------->|
  |                         |                  Harness reserves the Session
  |                         |                  and commits admission to Store
  |                         |                  before releasing the Provider
  |                         |<-- admitted run and cleanup -----|
  |<-- accepted ACK --------|                                  |
  |                         |                  bounded local history / context
  |                         |                  model -> tools -> bounded result
  |                         |                                  |
  |                         |<-- already-committed progress -----|
  |<-- product Timeline ----| atomic projection + source cursor |
  |                         |<-- committed waiting / terminal ---|
  |<-- product result ------| idempotent accounting / scheduling|
```

ACK confirms admission, not completion; events may race with ACK delivery.
Execution starts only after the execution journal commits its own durable admission. The
product view may lag an already-running Provider and catches up from the same
committed facts. Owned admission tasks prevent
request cancellation from orphaning an accepted operation. Progress delivery
excludes waiting/terminal facts; the separate channel carries the unique
settlement per invocation, including cumulative logical-Turn metrics. A missing
settlement is an explicit failure, not a synthesized successful completion.

The Kernel publishes current Turn metrics before propagating a failed model
step. Elapsed active time and the attempted round include that failed request;
usage remains limited to observed token accounting. Settlement retains the
original typed error and the latest canonical metrics.

Management submits Start or RespondUserAction intent, never a Provider reference
or checkpoint. The execution runtime resolves and validates its own waiting state, exact
action and checkpoint before entering the Provider. Product data loss or stale
continuation copies cannot become an execution prerequisite.

Product cancellation requests are separate from observed execution state:
cancellationRequested describes the management request; state and its event
cursor remain projections of committed execution facts. A rejected request clears
only its matching management token.

## Settlement, state and recovery

```text
Committed admission --> Running -- waiting settlement --> WaitingForInput
                           |                                    |
                           |                          Execution-local validation + same-Turn resume
                           |<-----------------------------------+
                           |
                           +-- completion/failure --> terminal commit
                           |
                           `-- cancellation --> cleanup outcome
                                                    |
                                  +-----------------+------------------+
                                  |                                    |
                              confirmed                            unconfirmed
                                  |                                    |
                            terminal commit                   retain active isolation
```

This is a lifecycle view, not an additional state machine. Store owns durable
active state; Service owns its live writer and product completion; Harness owns
tasks and cleanup. A waiting invocation releases live execution without ending
the logical Turn. Input reservations prevent settlement from overtaking an
uncommitted input. Terminal commits compare the expected durable tail.

`AgentRunSettlement::Finished` retains the original in-process `TalosResult<()>`
alongside the terminal event and metrics. Canonical messages travel as progress;
the terminal receipt stays bounded as history grows. Service reads the committed
Turn checkpoint for title and memory effects. A disconnect can use a ready
receipt from that exact invocation to confirm cleanup after Harness removal.
Report the original failure at its handling boundary; never reconstruct
diagnostics from a persisted `ApiError`.
Harness consumes the admission permit once and passes the admitted sequence,
event stream, settlement and cleanup guard to Service. Service uses that sequence
to exclude earlier waiting receipts from the same Turn during recovery.
An interrupt without a live writer waits for confirmed cleanup and a durable
terminal fact. Live completion, interruption and restart apply product effects
through the same receipt keyed by Session, history generation and execution offset.

History readers capture the exact Turn tail and page by Agent sequence within
that bound. The Store filters out other Turns, invisible generations and product
notices before decoding. If the captured tail disappears the reader must
reconcile. Subagent waits refresh on terminal delivery, timeout or a gap.
Provider artifacts remain private execution material.

| Situation | Recovery contract |
| --- | --- |
| Browser refresh while execution is live | Replay through a captured high-water mark, then receive live events; do not resubmit input |
| Waiting with an unclaimed continuation | Keep the pending input available |
| Claimed continuation with no subsequent durable progress | Resume the same Turn from the supported continuation and committed response |
| Another live process holds the session lock | Return `SessionHeld`. Do not settle, interrupt, or retry recovery. History stays readable |
| Lock acquired with an orphaned execution marker | Verify the exact Turn and owner peer and persist the cleanup confirmation under the execution lock. Resume a durable continuation or fail the running Turn once with reason `owner process exited`. Keep the lease through terminal settlement |
| Claimed continuation already advanced without a safe resume point | Do not replay old side effects; fail once after confirmed cleanup |
| Orphaned nonterminal execution without continuation | Recover from durable facts and fail after confirmed cleanup |
| Cleanup is still in flight in this process | `RunCleanupUnconfirmed`. Retain active isolation; do not fabricate completion |

A finite, Turn-scoped Timeline subscription may end as interrupted after a
current cleanup-unconfirmed notice. This ends the observation only: the execution
retains admission, the Session stream stays open, and the warning is not a
terminal fact. A later execution fact supersedes the old warning during replay. A valid resumed
cursor receives the same typed close as a live observer; invalid cursors are
rejected independently.
CLI callers require a successful terminal fact before reporting success.

JSON-RPC includes the subscription ID on Timeline events, active Turn changes,
queue revisions, automation invalidations and termination. A Session ID alone
cannot identify an observer. Desktop restores each Computer, cursor and Turn
filter after restart, then maps the new subscription ID back to the renderer
handle. Cancelling one reader leaves other observers and execution running.
HTTP SSE keeps the invalidations scoped to the response stream. After a gap,
read the latest snapshots and replay durable events from the retained cursor.

The Kernel keeps live text and File IDs in the pending tool continuation until
the original tool batch finishes. Another user action carries the same input
forward without reading attachments and retains live input queued during the
replay. The Provider resolves and authorizes the files when the Kernel is ready
to apply the input. Before the next model call, the budget guard protects the
latest live input. An unavailable file or exhausted budget fails the Turn with
the corresponding typed error after the tool result.

Natural completion and cancellation converge through the durable terminal
commit boundary. Cancellation does not automatically dispatch queued work.
Neither arbitrary-position resume nor exactly-once external tool effects are
guaranteed. Provider `compact_session`, `clear_session`, and `retire_session` have distinct
contracts (`AgentSession::close` remains private to `retire_session` and
shutdown); see [Domain model](DOMAIN_MODEL.md).

Restart and ownership-handoff recovery combine three paths with zero read-path
mutations: (1) owner startup reconciliation (`reconcile_interrupted_deliveries`
in `talos-base/src/application_runtime.rs` -> `turns/recovery.rs`) settles
interrupted delivery, pending titles/notices, and orphaned turns; (2)
on-acquisition reconciliation (`reconcile_session_on_acquisition`) reconciles
pending work whenever a mutating Turn or Session operation acquires
`SessionOwner` + `SessionGate`; and (3) bounded periodic non-blocking `try_pin`
reconciliation (`ApplicationHost::start_background_reconciliation` ->
`reconcile_session_delivery_if_owned`) in `Server | Desktop` host maintenance
reconciles sessions with undelivered events or pending settlements while
skipping foreign-held sessions (`SessionHeld` / `try_pin == None`).

## Product notices share the durable Timeline

```text
Agent progress / settlement             Service product-effect failure
            |                                        |
            v                                        v
      AgentEvent                              SystemNotice(ApiError)
      execution sequence                      no execution sequence
            |                                        |
            +----------------+-----------------------+
                             v
                   Store: one durable Timeline
                   stable event ID + global cursor
                             |
                    +--------+--------+
                    v                 v
              Session stream     History + notices

Only Agent facts --> Agent reducer / checkpoint / Provider continuation
```

Eligible Memory reflection (`turns/reflection.rs`, `UserWorkspaceMemoryReflection`)
runs before terminal commit on eligible primary Kernel Turns. Title generation
(`sessions/title.rs` and `turns/title.rs`) keeps retention, Kernel LLM title
generation, and Pi input-derived titles in `sessions/title.rs`, invoking
`AgentHarness::native_session_title` only when `capabilities().native_sessions`
is true. Host schedules Dream maintenance. Service `sessions/dream.rs` selects
eligible Kernel Sessions and holds the idle lease across receipt lookup,
formation and acknowledgement. `agent/harness/src/dream.rs` coordinates formation with
`SqliteExecutionStore`, which persists progress and usage. Bounded Provider
execution (`AgentHarness::form_session_memory`) runs in `agent/harness/src/invocation/dream.rs`
only when `AgentCapabilities::dream_memory` is true. Auxiliary failures produce
warnings without replacing the main execution result; product accounting retries
read the same execution result without another model call.
`timeline/` (`TimelineEventService`, `TimelineSubscriptionService`) is strictly
read-only against `SqliteExecutionStore` plus post-commit broadcast and never
mutates delivery cursors, settlements, or scan state.
Other completion effects, including usage and queue handling, have their own
failure boundaries. Notices can therefore precede or follow the terminal fact.
Interactive clients retain Session subscriptions; Turn-limited subscriptions
end at the terminal fact. Durable publication resolves order across writers.
If notice persistence fails, report that failure separately without inventing a
replay cursor. See [Error handling](../development/DEVELOPMENT.md#error-handling) for report ownership and
[SDK architecture](../../sdk/README.md) for replay/presentation rules.

## Subagent execution

Subagent collaboration is orthogonal to Agent Provider registration.

```text
Parent Session / Turn / provider_kind (+ tree_root_session_id)
                 |
                 v
Harness validates the parent context for the collaboration tool
                 |
                 v
Create Child Session and Child Turn
                 |
                 v
Inherit provider_kind and tree_root_session_id (deriving bound_agent_id from root)
                 |
                 v
Use the bound Turn path -> same AgentHarness -> same AgentProvider
                 |
                 v
Child Timeline and result projection
```

At creation, the child Session saves the spawning Session's effective model
selection (including reasoning effort) and permission mode. It uses the same
Computer, Agent, workspace, project and working directory. The runtime applies its
existing Sandbox policy for that Agent using the inherited permission mode.
This applies at every level of the Session tree. Subsequent parent Session
configuration changes apply to children spawned after the change. Cross-Agent
delegation, if introduced, must be a separate explicit product capability.

Child Turn admission shares the primary Session's collaboration limits.
`agent.subagent_admission.max_depth` defaults to three child levels and is
checked before creating a child Session within the canonical path limit. Set it
to one to allow direct children only. `max_active_turns` defaults to twenty
active child Turns per tree. The Turn Store checks capacity for a child's first
Turn in the same transaction that inserts the active Turn. A child with a
settled Turn can start a follow-up at capacity. Running, waiting, and cancelling
child Turns all count against new children until settlement.

Rejected admission returns `sessionBudgetExceeded` without starting execution.
The spawn admission task owns cleanup of a rejected child even if the request
is dropped. Repeating an interrupt can confirm cleanup of a cancelling child
and release the slot. When a child reports unconfirmed cleanup, the interrupt
tool returns the typed failure in its result. The child retains its cleanup
ownership and slot. The calling Turn settles using cleanup of its own tasks.
Parent Turns and existing message delivery, waiting, and interruption need no
child slot. Separate primary Session trees admit independently.

See [Subagent Turn admission](../../spec/fix-013-subagent-admission/design.md)
for the policy and verification contract.

Session messaging (`sessions/send.rs` -> `TurnService::session_send`) authorizes
the actor, source, and target Sessions, pins `SessionOwner`, acquires the local
read gate, resolves settings, and dispatches under `SessionGate`. Session Fork
(`sessions/fork.rs` -> `TurnService::fork_session_history` +
`TurnService::project_fork_history`) derives a deterministic child ID
(`SHA-256(user_id, session_id, request_id)`), restricts new Forks to primary
ordinary Provider standard Sessions (`tree_root_session_id.is_none()` and no
`bound_agent_id` / `agents.conversation_session_id`), locks `(source, target)`
in deterministic order when `uses_native_sessions` is true (invoking
`AgentHarness::fork_native_session` only when `capabilities().native_sessions`),
reconciles the source if needed, and preserves idempotent replay of an already
accepted Fork even after source deletion.

## Tool capability flow

```text
Model tool call
      |
      v
Tool registry and deferred discovery
      |
      v
Permission policy and optional user interaction
      |
      +-- denied -------------------------> typed tool failure
      |
      v
Execution plan and sandbox selection
      |
      +-- built-in tool
      `-- MCP server tool
      |
      v
Typed result -> execution fact commit -> product projection -> Timeline
      |
      `------> bounded next model input
```

Skills supply instructions and available capabilities; they are not a third
tool execution backend. This diagram describes the current Kernel integration;
future native Providers must prove their capability/policy boundaries explicitly.
Policy, sandbox, MCP initialization, and schema failures remain visible. The
Provider must not retry through a weaker execution path without an explicit
policy decision.

## MCP implementation rules

- MCP definitions and credentials belong to installed Plugins. YAML owns Plugin sources/roots and global MCP tool policy, not a second server list. The selected Computer loads enabled manifests and owns token/OAuth storage.
- `talos plugin skill|mcp add <name[@marketplace]>` installs from a Marketplace source. `list`, `enable`, `disable`, `update`, and `remove` manage installations by type and name through the existing SDK and Service. `--node` selects a Computer. Omission uses the local Computer.
- `talos plugin skill|mcp add --file <path>` registers a local package on the selected Computer. Use a ZIP with one plugin directory or a standalone MCP `mcp.json`. Replace a local package by adding a new file with `--replace`. The shared scanner reads `mcp.json` and existing `talos-mcp.json` manifests. See the [Plugin lifecycle spec](../../spec/feat-056-plugin-lifecycle-and-packages/design.md) for the package contract.
- Keep tool and call-state mutation in existing MCP connection/tool call manager boundaries. Do not thread mutation through unrelated function parameters.
- Reuse connections according to incremental checks, lifecycle state, and negotiated capabilities; avoid unnecessary session or connection resets.
- Strongly type servers, tools, resources, prompts, call results, capabilities, and transport configuration. Model user configuration, runtime state, source, installation/startup method, and errors separately.
- Persist auditable startup commands, environment variables, working directories, and permission boundaries for external servers. Surface initialization failures, schema mismatches, disconnections, and permission errors explicitly.

## Context rules

These constraints govern context injected by Talos runtime code, not the development assistant's file reads, documentation, or work reports.

- Build context incrementally without rewriting historical items. Preserve content order and structure to avoid unnecessary cache invalidation.
- The static communication policy directs the model to compare completed tool results since the last visible update with the task goal. A brief Commentary checkpoint combines new findings or blockers and explains the remaining question before a consequential quiet check. Extended research made of short tool calls also has checkpoints when early findings are verified or the evidence source changes. After 30 seconds of tool work without visible commentary, the next working request can add a private reminder to report verified progress before further calls. The reminder uses runtime context on the existing request. The timeline shows routine tool status. A user-requested reasoning language is separate guidance for generated thinking text.
- Generic tool-failure recovery guidance belongs to the typed static prompt policy. Keep individual failure details in their existing tool-result envelope; do not append runtime `system` messages after conversation history.
- A model call with observed malformed JSON arguments still fails tool execution and remains unchanged in canonical items and trajectory. When adding that call to model context, use an empty object for its argument projection so strict protocol templates can consume the following tool error and let the model retry. Preserve valid JSON arguments, including scalar values; never repair the actual execution input.
- Represent injected fragments as typed context objects using the project's injection interface; record source, boundaries, trimming policy, and token-cost assumptions instead of scattering string concatenation.
- Bound every injected item, list, log, file fragment, and tool result before model injection. Enforce the configured hard cap; no individual item may exceed 10K tokens.
- Mark new items that may exceed 1K tokens as high risk and obtain human review before merge or release. Prepare the implementation, cap/trimming verification, and review materials first; do not mark delivery complete before review.
- Explicit compaction changes Provider context and exposes its operation through canonical events; it does not rewrite committed product history.

## State rules

- Configuration owns defaults, root paths, and derived merging, filtering, and deduplication. Pass configuration/context objects instead of scattered scalars. Tests may override config but must not alter real defaults to fit fixtures.
- Database-backed capabilities belong in an owning `xxx-store` module or crate with `XxxRecord` and `XxxStore`; keep unrelated business stores separate. Records stay within the store/repository boundary. Services convert them to business DTOs or `XxxInfo` / `XxxResponse` for SDK, Gateway, protocol, and UI callers.
- Design persistent writes for concurrency, crashes, and partial failure. Use locks, temporary writes, atomic replacement, and fsync where required. Multi-resource updates, including directory-plus-state changes, define ordering, rollback, and recovery.
- Never delete old data before its replacement is durable or permanently remove an installation before recording its state. Crash cleanup consults state records, not names alone.
- Terminal Turn states are written only after the corresponding outcome is known.

## Implementation and upgrade references

- [Turn admission](../../talos-rs/crates/agent/harness/src/admission.rs) and [Service handoff](../../talos-rs/crates/orchestration/service/src/turns/admission.rs)
- [Timeline writer](../../talos-rs/crates/orchestration/service/src/turns/timeline_writer.rs)
- [Execution Store](../../talos-rs/crates/orchestration/store/src/execution/mod.rs)
- [SQLite schema](../../conf/migrations/sqlite/0001_init.sql) and [Startup schema inspection](../../talos-rs/crates/orchestration/store/src/migration.rs):
  single `0001_init.sql` initial schema with read-only startup inspection
  (`inspect_embedded_schema_read_only`) that rejects incompatible legacy stores
  before writes; see [Data upgrades](../../deploy/README.md#data-upgrades).
