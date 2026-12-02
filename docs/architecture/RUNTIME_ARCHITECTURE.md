# Agent Provider and durable execution architecture

[Chinese](RUNTIME_ARCHITECTURE_zh.md)

## Ownership chain

```text
TalosService
    |
    +-- owns product lifecycle, management requests and fact projection
    |
    v
Coordinator
    |
    +-- resolves Routed or Exact Agent bindings
    |
    v
AgentRegistry
    |
    +-- returns a registered AgentHarness
    |
    v
AgentHarness
    |
    +-- owns Worker execution, durable admission, cancellation and event consistency
    |
    v
AgentProvider SPI
    |
    +-- creates one in-memory AgentSession per Talos Session
    |
    +-- KernelAgentProvider [current] -> KernelAgentSession -> Agent Kernel
    +-- CodexAgentProvider -> shared ACP runtime -> codex acp
    +-- AntigravityAgentProvider -> shared ACP runtime -> agy acp
    +-- PiAgentProvider -> shared ACP runtime -> pi-acp
    `-- ClaudeCodeAgentProvider [planned]
    |
    v
Agent progress + unique settlement
    |
    v
Worker journal commit -> product Store projection -> Timeline -> SDK / client
```

`TalosService` is the product-facing facade. Protocol adapters call it instead
of constructing stores, Providers, or registries directly. The Agent Kernel
subsystem (`talos-agent-kernel`) is the private execution engine used by
`KernelAgentProvider`; it is not the universal implementation behind every
future Agent Provider.

## Multiple Agents and Agent Provider SPI

Multi-Agent registration and Provider implementation are separate dimensions:

```text
Agent configuration
    |
    +-- AgentDefinition: default  -> kind=kernel -> KernelAgentProvider
    +-- AgentDefinition: reviewer -> kind=kernel -> KernelAgentProvider
    +-- AgentDefinition: coder    -> kind=codex       -> CodexAgentProvider
    +-- AgentDefinition: analyst  -> kind=antigravity -> AntigravityAgentProvider
    `-- AgentDefinition: pi       -> kind=pi          -> PiAgentProvider
    |
    v
AgentDefinitionLoader
    |
    v
Composition Root selects a ready AgentProvider from typed config
    |
    v
AgentRegistry stores multiple AgentHarness registrations by Agent id
    |
    v
Router / Coordinator resolves the initial Session binding
    |
    v
Later Turns dispatch with that Session's exact Agent binding
```

Multiple Agent definitions may use the same Provider implementation with
different identities, models, or typed Provider configuration. Workspace scope
is resolved independently from Workspace configuration and trusted User identity. A
new implementation targets `AgentProvider` plus `AgentSession` and remains
behind the common Harness lifecycle; Coordinator must not downcast or branch on
a concrete Provider kind.

The Harness stores only the SPI. Kernel-specific request, event, continuation,
and transcript types stay behind `KernelAgentProvider`. When the Worker has no
explicit Agent definitions, it registers the default Kernel Provider.

The Worker also accepts `agent.agents[].provider.type` values `codex`,
`antigravity`, and `pi`. The selected Worker must have the corresponding
`codex acp`, `agy acp`, or `pi-acp` executable available on its PATH.
Use a trusted Worker with the vendor's local login already set up. ACP runs
with the Worker process's user and environment. The external Agent owns its
native model, sandbox/mode, and vendor billing. Talos permission settings govern
Talos-hosted tools; they do not reconfigure a vendor mode by guessing its labels.
Model and reasoning choices propagate only through exact advertised option IDs.
Server routing retains the existing Agent deployment and Session ownership.

ACP Providers share one stdio runtime using the official ACP Rust SDK 5.6.1. It
prefers preview v2 and negotiates v1 fallback. Worker state holds the private
vendor-session binding and a bounded current Session activity snapshot. Each
authorized revision replaces the previous snapshot in the same generation;
canonical Turn history retains its existing journal. Resume
waits for v2 replay completion; v1 load requires the peer's advertised capability.
Neither operation re-sends an earlier prompt. Clear removes the Talos binding so
the next Turn opens a fresh external session; it does not delete vendor history.
A resumable external conversation is distinct from a durable in-flight request.
Disconnected interactions become execution-unknown rather than being replayed.

Session activity owns root/native-child messages, tools, terminal bytes, plans,
notices, compaction, usage and independent interaction requests. Foreground idle
or cancellation does not cancel the reported background entities. Per-entity
cancellation validates the owner, generation, native scope and advertised
capability. An acknowledgement is a request receipt; only a later Agent update
confirms completion. Native child cancellation stops its foreground, while its
surviving tools and terminals remain individually controllable. Public read,
cancel and interaction-response paths use the existing HTTP/AppServer/SDK and
Worker RPC routes. Web and TUI expose requests; noninteractive CLI execution
reports external input requirements without granting them automatically.

Permissions preserve the original subject, tool patch and exact option IDs.
Forms and URL interactions use typed actions, including decline/cancel, original
scope, and independent URL completion. Multiple requests can coexist while the
Turn continues receiving output. Incoming request cancellation dismisses the
exact action. Media inputs use the authorized AttachmentReader; media outputs
enter the existing FileService before messages retain only managed references.
Unsupported media or unadvertised optional content is rejected explicitly.

Negotiated native MCP-over-ACP exposes the existing Worker tool executor, plugin
MCP runtime and original authorization policy. Credentials remain with their
existing Worker owners. Host execution requires an announced tool scope owned
by the current admitted invocation; native children inherit their original
invocation. Old/background entities cannot acquire a later Turn's resource
loan. A foreground admission ending revokes that loan; it does not claim the
external Agent's independent background work ended. Tool questions, sandbox
approvals and dynamic results use the same typed Session interaction path.

Worker trusted-context sources reuse existing bootstrap precedence/budgets,
User Workspace Memory and enabled skill metadata. The adapter appends the
snapshot to the vendor prompt only with negotiated system-prompt support and
requires declared support for each requested additional directory. Missing
required context capabilities fail before Session setup. This is not a skill installation
API or a live system-prompt replacement. Native skill references require an
exact advertised host-file identity. Title generation and automatic shared-memory
reflection use the existing Worker auxiliary-model owner for all providers and
record its actual usage separately from vendor metrics.

Explicit Kernel compaction, arbitrary waiting-Turn checkpoint restoration and
client-owned interactive terminal operations have no equivalent native ACP v2
operation. The SPI returns explicit unsupported results where applicable.
Dream Memory remains Kernel-owned: its current canonical memory-context
projection has no cross-provider contract, and external providers reject it
before invoking a model.

Native history and configuration use the typed experimental `session/manageNative`
API, forwarded through the same authorized Session binding and Worker maintenance
reservation. HTTP uses `POST /v1/sessions/{id}/native-management`; Rust/TypeScript
SDKs expose `manageNativeSession`, and the CLI exposes `talos native-session`.
The Worker handles listing and opaque pagination, status, defaults/options, exact
configuration values, title, archive/unarchive, deletion, native close, new,
resume and fork. Known select groups, Boolean values, command/skill descriptors,
nullable state and full-width usage survive every transport. Unknown option kinds
are displayed as unsupported, never interpreted as text fields. A native model
or reasoning choice persists in the private binding across reconnects and is
not overwritten by an unchanged Talos model selection. An explicit change to the
canonical Talos selection restores that selection's authority. Imported native
history retains its own model configuration until such a change.

`session/create` (HTTP `POST /v1/sessions`) creates an empty product Session using
the existing creation owner, without submitting a Turn. Native new/open/fork bind
only an empty, quiescent Talos destination; native replay remains in Session
activity rather than being rewritten into canonical Talos Turns. Native IDs and
list cursors never grant access by themselves. A listed target is revalidated
against the same authoritative cwd, page cursor and archive filter. Restricted
native children cannot receive these management operations. Fork positions come
from the Agent's actual cursor announcements, with immutable anchors and patched
capabilities; the view retains the most recent activity-budget-sized set.

Native new/open/fork and configuration that activates a saved session use the
same Worker checkout admission owner as a Turn, including empty destinations.
Checkout admission locks end before waiting for native interactions. Each host
MCP request resolves its current admitted checkout and sandbox roots through the
shared tool-context builder. An existing native process remains bound to its
original cwd: a changed binding fails explicitly rather than silently creating a
replacement conversation. Native session/cursor forks remain independent from
portable canonical-history imports.
If native setup is acknowledged but the local binding write fails, the Worker
closes the new native session and preserves the original typed persistence error
and previous binding. The caller must inspect native history before retrying:
closing retains vendor history, and a failed response does not roll back the
acknowledged native fork.

Read-only initialization does not create or resume a native Session. In particular,
closing a native Session and querying its status does not reopen it. Capability
checks distinguish unsupported operations from unreported values. Optional
`auth/status` returns only reported authentication/account metadata, including
unknown state; it does not prove subscription entitlement or available quota.
Native token/context/cost reports do not imply remaining subscription allowance,
reset time or rate-limit windows. Login/logout remain outside this integration;
the user signs in through the vendor CLI before real integration acceptance.
Negotiated provider endpoint configuration accepts only explicit caller values
and never forwards stored Talos credentials automatically. Account and provider
configuration responses do not enter canonical Turn history.

Host shutdown first stops product scheduling and new admission. The owning
Worker stops its local Harness execution and joins its execution recorders while
source registration and read authorization remain available for product delivery
to drain. Coordinator then performs the single final Session/Provider teardown.
Standalone Worker shutdown uses the same recorder-before-Provider ordering. The
local `stop_execution` lifecycle port has no RPC counterpart.

Closing a product host detaches observation of independently hosted Workers at
observation wait boundaries; it does not interrupt their admitted Turns or invent
terminal events. In-flight admission, input and product transactions finish their
existing handoff, preserving source cursors, command identities and unapplied
business receipts. Completion during shutdown may settle accounting but cannot
dispatch another queued, Goal or Loop Turn.

## Kernel-backed Turn execution

The following flow is the built-in `KernelAgentProvider` path. Other Providers
may use different private backends, but must return the same standardized Agent
events, results, capabilities, cancellation behavior, and continuation behavior.

```text
Client               Product Service              Worker / Harness / Provider
  |                         |                                  |
  |-- Turn request -------->| validate product policy           |
  |                         |-- domain command --------------->|
  |                         |<-- paused execution -------------|
  |                         |-- commit original admission ---->|
  |                         |                  Worker journal commits first
  |                         |                  then releases Provider execution
  |                         |<-- admitted facts / receipt ------|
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
Execution starts only after the Worker commits its own durable admission. The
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
or checkpoint. The Worker resolves and validates its own waiting state, exact
action and checkpoint before entering the Provider. Product data loss or stale
continuation copies cannot become an execution prerequisite.

Product cancellation requests are separate from observed execution state:
cancellationRequested describes the management request; state and its event
cursor remain projections of committed Worker facts. A rejected request clears
only its matching management token.

## Settlement, state and recovery

```text
Committed admission --> Running -- waiting settlement --> WaitingForInput
                           |                                    |
                           |                          Worker-local validation + same-Turn resume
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
History results are bounded projections of committed facts, not another stored
transcript or result JSON. Provider artifacts remain private execution material.

| Situation | Recovery contract |
| --- | --- |
| Browser refresh while execution is live | Replay through a captured high-water mark, then receive live events; do not resubmit input |
| Waiting with an unclaimed continuation | Keep the pending input available |
| Claimed continuation with no subsequent durable progress | Resume the same Turn from the supported continuation and committed response |
| Another live process holds the session lock | Return `SessionHeld`. Do not settle, interrupt, or retry recovery. History stays readable |
| Lock acquired with an orphaned Worker marker | Verify the exact Turn and coordinator and persist the cleanup confirmation under the Worker lock. Resume a durable continuation or fail the running Turn once with reason `owner process exited`. Keep the lease through terminal settlement |
| Claimed continuation already advanced without a safe resume point | Do not replay old side effects; fail once after confirmed cleanup |
| Orphaned nonterminal execution without continuation | Recover from durable facts and fail after confirmed cleanup |
| Cleanup is still in flight in this process | `RunCleanupUnconfirmed`. Retain active isolation; do not fabricate completion |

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
guaranteed. Provider `compact`, `clear` and `close` have distinct contracts; see
[Domain model](DOMAIN_MODEL.md).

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

Eligible Memory reflection runs on the Worker before its terminal commit. Title
generation is a Worker semantic operation over its retained successful Turn; the
product consumes the retained proposal and actual usage during completion. Both
use the target Worker configuration. Auxiliary failures produce warnings without
replacing the main execution result; product accounting retries read the same
Worker result without another model call.
Other completion effects, including usage and queue handling, have their own
failure boundaries. Notices can therefore precede or follow the terminal fact.
Interactive clients retain Session subscriptions; Turn-limited subscriptions
end at the terminal fact. Durable publication resolves order across writers.
If notice persistence fails, report that failure separately without inventing a
replay cursor. See [Error contract](ERROR_MODEL.md) for report ownership and
[Client architecture](CLIENT_ARCHITECTURE.md) for replay/presentation rules.

## Subagent execution

Subagent collaboration is orthogonal to Agent Provider registration.

```text
Parent Session / Turn / Agent binding
                 |
                 v
Collaboration tool validates the parent context
                 |
                 v
Create Child Session and Child Turn
                 |
                 v
Inherit the parent's exact Agent binding
                 |
                 v
Re-enter Coordinator -> same AgentHarness -> same AgentProvider implementation
                 |
                 v
Child Timeline and result projection
```

At creation, the child Session saves the spawning Session's effective model
selection (including reasoning effort) and permission mode. It uses the same
Worker, Agent, workspace, project and working directory. The Worker applies its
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
Typed result -> Worker fact commit -> product projection -> Timeline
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

- MCP definitions and credentials belong to installed Plugins. YAML owns Plugin sources/roots and global MCP tool policy, not a second server list. The selected Worker loads enabled manifests and owns token/OAuth storage.
- `talos plugin skill|mcp add <name[@marketplace]>` installs from a Marketplace source. `list`, `enable`, `disable`, `update`, and `remove` manage installations by type and name through the existing SDK and Service. `--node` selects a Worker. Omission uses the embedded Worker.
- `talos plugin skill|mcp add --file <path>` registers a local package on the selected Worker. Use a ZIP with one plugin directory or a standalone MCP `mcp.json`. Replace a local package by adding a new file with `--replace`. The shared scanner reads `mcp.json` and existing `talos-mcp.json` manifests. See the [Plugin lifecycle spec](../../spec/feat-056-plugin-lifecycle-and-packages/design.md) for the package contract.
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

- [Admission driver](../../talos-rs/crates/orchestration/service/src/turn/agent_execution.rs)
- [Commit writer](../../talos-rs/crates/orchestration/service/src/turn/agent_execution/timeline_writer.rs)
- [Execution Store](../../talos-rs/crates/orchestration/store/src/session/agent_execution.rs)
- [Protocol and data upgrade boundaries](ERROR_MODEL.md#upgrade-and-rollback):
  coordinated protocol 0.4 consumers, transactional migrations and backup restore.
  Archived legacy Timeline data is not automatically exposed as current History.
