# Agent Work and authorized Session communication

**feat-067 · Draft · 2026-12-17** · [Baseline fe665b3](https://github.com/apilots/talos/commit/fe665b32028e0081b29c7415d1072d244ee53031) · [Registry](../REGISTRY.md)

An Agent can delegate work, end its Turn, and later act on a result in the right conversation. The user can still ask unrelated questions, correct the objective or cancel while the other Agent works. No model polls for completion. The design below describes proposed behavior.

## Ownership and delivery order

| Issue | Owns | Dependency |
| --- | --- | --- |
| [#292 · Session communication](https://github.com/apilots/talos/issues/292) | Discover and read authorized Sessions, send to one existing Session, persist acceptance, recover admission and carry provenance | Run the Kernel Tool on the Worker. Keep client ingress in `TalosService`. Can ship independently. |
| [#295 · Agent Work](https://github.com/apilots/talos/issues/295) | Bind independent work Sessions, delegate, decide completion, attribute events, apply outcome rules, report results and route approvals | Uses the Session operations from #292. Does not depend on model Tool availability or Swarm. |
| [#279 · Swarm](https://github.com/apilots/talos/issues/279) | Team membership, coordination, board visibility, ownership, integration and independent verification | Parallel design. Integration consumes #295 work bindings, events and wake-ups over #292 delivery. |

### Which Talos operation fits the request?

| Request | Use | Lifetime |
| --- | --- | --- |
| Ask in the current conversation or inspect another Session | Ordinary Turn or checked history read | A read produces no target Turn. |
| Send a bounded input to an existing Session | #292 delivery | Ends at confirmed admission or final non-admission. |
| Split the current Turn into child tasks | [SubagentService](../../talos-rs/crates/orchestration/service/src/subagent/service.rs) | The parent Turn owns the subtree. Its children inherit the Agent and environment. |
| Keep pursuing a Session goal or run periodically | [Goal or Loop](../feat-053-session-goal-loop/design.md) | [`SessionAutomationService`](../../talos-rs/crates/orchestration/service/src/automation/goal_loop.rs) manages the Goal or Loop in that Session. |
| Delegate an objective that outlives the calling Turn | #295 `WorkRecord` | The work ID survives multiple Turns. A return can be passive. |

Only the last case needs an internal `WorkRecord`. It links an objective to the Agent and Session responsible for the result. A [`WorkOutcomeRule`](outcome-rules.md) can request a new Turn in the delegating Session when a particular outcome occurs. Session and Turn retain their [existing meanings](../../docs/architecture/DOMAIN_MODEL.md).

Start with Agent A delegating to B during Turn A1. First verify that B can return a result after A1 ends without starting another Turn in A. Add a single authorized wake through the same delivery path. Multi-work aggregation is deferred. Configured jobs and external observations are a later integration milestone. The rest of the #292 Tool surface can proceed independently. Swarm owns team workflow.

### Reading guide

| Sub-spec | Questions and diagrams |
| --- | --- |
| [1 · Session communication](communication.md) | Who can read or send? Where do client requests, Tool calls and automatic follow-ups meet? How do busy Sessions and lost acknowledgements recover? |
| [2 · Work triggers and lifecycle events](events.md) | Why did a Turn start? How does an Agent message differ from a rule that wakes the delegating Agent? |
| [3 · Outcome rules and user decisions](outcome-rules.md) | How does A wake after its Turn ends? What if B needs approval or several Agents finish together? |
| [4 · Persistence and acceptance](recovery.md) | Who commits each record? Which failure windows, permissions, causal loops and recovery cases must tests cover? |

## Architecture

Implement Agent Work in `talos-service`. Expose it through the existing [`TalosService`](../../talos-rs/crates/orchestration/service/src/service/facade.rs) and add `AgentWorkService` as an internal service alongside `SubagentService`. The [Gateway](../../docs/architecture/ARCHITECTURE.md#boundary-ownership) authenticates client requests. The Worker executes Turns. This proposal adds no server process.

```mermaid
flowchart TD
    UI["Client SDK"] --> Gateway["HTTP, App Server or embedded Gateway"]
    Gateway --> API["TalosService"]
    Tool["Kernel session Tool"] --> Local["Worker Session operations"]
    API --> Work["AgentWorkService"]
    API -->|"Checked client send"| Local
    Work --> Store["talos-store · work and delivery intent"]
    Store -->|"Retry with stable key"| Local
    Local --> Journal["WorkerExecutionStore"]
    Local -->|"Admit delivery locally"| Harness["Worker Harness"]
    Harness --> Journal
    Journal -->|"Committed facts via AgentCoordinator"| Turn["TurnService"]
    Turn --> Work
```

### Where the code runs

[`talos-base`](../../talos-rs/crates/app/talos-base/src/application_runtime.rs) constructs `TalosService` and connects it to the Worker through `AgentCoordinator`. The Session Tool operates on one Worker, including a standalone Worker. For #292, both embedded and standalone Workers support the [selected machine contract](communication.md#selected-machine). The separate #295 delegation proposal initially requires one embedded Worker.

| Deployment | Execution path |
| --- | --- |
| Desktop App Server or [embedded TUI](../../talos-rs/crates/app/talos-base/src/lib.rs) | The local process runs `TalosService` and the embedded Worker. Local delegation and recovery require no connection to Talos Server. |
| [Talos Server](../../talos-rs/crates/app/talos-base/src/server_runtime.rs) with an embedded Worker | The Server process runs the same services. An authenticated remote client can request work there. |
| [Standalone Worker](../../talos-rs/crates/app/talos-worker/src/registration.rs) | Route authorized client sends and history to the selected Worker. Its Kernel Tool uses the same local operations offline. Cross-machine Session communication and initial #295 delegation to standalone targets are out of scope. |

### Who does what

- [`ResourceAccessService`](../../talos-rs/crates/orchestration/service/src/access/service.rs) checks client and work access to the target. The Worker derives the account from the admitted caller. The Session Tool lists and reads its ordinary local primary Sessions across workspaces and projects. Child and work Sessions keep separate Tool paths. `AgentWorkService` verifies the user's permission for delegation and follow-up, evaluates completion and selects the next action.
- [`SessionService`](../../talos-rs/crates/orchestration/service/src/session/service.rs) creates the execution Session. `talos-store` persists the work, its Session ID, delivery intents and pending actions.
- [`TurnService`](../../talos-rs/crates/orchestration/service/src/turn/service.rs) reconciles committed events through [`AgentCoordinator`](../../talos-rs/crates/orchestration/coordinator/src/trait.rs). The Worker selects eligible inputs, validates execution scope, runs the Turn and records admission, pending input and outcomes in [`WorkerExecutionStore`](../../talos-rs/crates/agent/store/src/execution/mod.rs).

Kernel and capable [ACP Providers](../docs-001-acp-capability-matrix/design.md) can execute bounded tasks. Clients can delegate from an authorized Session, including ACP. Only Kernel models with the relevant Tools can delegate or fetch additional evidence themselves. An ACP wake must be self-contained. If required evidence cannot fit, show a review card. Never inject Talos Tools or MCP into ACP.

### Client and Tool contracts

Use the [Gateway manifest](../../talos-rs/crates/gateway/app-protocol/src/manifest.rs) for the proposed client methods. Define each request and response once in `talos-types`. Derive schemas and SDK types using the existing [API conventions](../../docs/development/API.md). Use string IDs, camelCase fields and tagged actions. Reserve `AgentWorkService` for internal orchestration. Expose a `WorkSummary` with `workId`, `objectiveRevision`, `agent` (`AgentRef`), `sourceSessionId`, `executionSessionId`, `task` and `status` (`pending`, `running`, `waitingForInput`, `blocked`, `awaitingReview`, `completed`, `failed` or `cancelled`). Derive status from the current revision and live Session facts. Use `blocked` when execution cannot proceed without missing evidence or scope. Give a pending live action precedence over that status.

| Client method | Request | Response |
| --- | --- | --- |
| `agentWork/list` | Optional Agent or source Session filter, `cursor`, `limit` | `data` of `WorkSummary`, `nextCursor` |
| `agentWork/read` | `workId` | Summary, authorized evidence, pending `reviewEventId` and outcome rules with their IDs |
| `agentWork/create` | `sourceSessionId` and [delegation arguments](outcome-rules.md#registration-and-response-policy) | `WorkSummary` |
| `agentWork/revise` | Tagged change of `objective` (task, criteria and actions) or `outcome` (existing rule ID and replacement action) | Updated `WorkSummary` |
| `agentWork/accept` | Accept the proposal identified by `reviewEventId` | Updated `WorkSummary` |
| `agentWork/cancel` | Cancel the current objective | Updated `WorkSummary` |
| `agentWork/delete` | Settled work only | Deleted `workId` |

Every mutation takes `clientRequestId`. Except for create, require `workId` and `expectedRevision`. Return the saved result on an identical retry. Reject stale or conflicting writes. Only `revise` with `objective` changes the task and increments `objectiveRevision`. Changing an outcome action keeps the same objective. Request changes via `revise`. Keep [live Turn input](outcome-rules.md#two-different-kinds-of-waiting) on the existing Turn API.

Register each Kernel Tool only when its implementation is available. Bind `session` directly inside the Worker. [`session`](communication.md#session-operations) owns list, read and send. `agent_work` owns list, read, create and objective revision. Outcome edits are client-only. Use the same typed arguments, deriving caller, source Session and request key from the invocation. The model cannot approve or delete work. No Tool accepts a trigger source, execution binding or authorization grant.

Publish [`agentWork/changed`](../../talos-rs/crates/gateway/app-protocol/src/notifications.rs) with only `workId` through existing [`TimelineSubscription`](../../talos-rs/crates/orchestration/service/src/timeline/types.rs) streams for authorized source, execution and existing fixed Sessions. Deliver the same invalidation over HTTP Session events, App Server and embedded clients. Recheck visibility before delivery and on refresh. On open and reconnect, call `agentWork/list` by `AgentRef` even if the fixed Session has no row. An uncreated Session has no live subscription.

### Existing names and identities

- [`AgentWorkItem` and `AgentWorkKind`](../../talos-rs/crates/common/types/src/session.rs) describe Provider background tools, terminals and subagents. Their `SessionActivityAction::CancelWork` targets those items. Cancelling an objective uses its work ID and revision, never a Provider item ID.
- [`AgentActivity`](../../talos-rs/crates/common/types/src/personal_agent.rs) tracks the fixed conversation's directory timestamp. A work card reads the work binding and authorized Session state. It adds no activity stream.
- Keep `SessionTreeIdentity::Primary` and [`AgentExecutionPurpose::Turn`](../../talos-rs/crates/common/agent-protocol/src/execution_events.rs). Add an optional, unique `work_id` to [`SessionRecord`](../../talos-rs/crates/orchestration/store/src/session/types.rs) for dedicated execution Sessions. No new public Session kind or execution mode is needed.

### Identity and execution

Work coordinates an objective, revisions, evidence and outcomes above the existing Agent Harness. The Harness continues to execute ordinary Turns. The proposed private primary Session per work isolates history and preserves continuity across revisions. This allocation belongs to #295. Session discovery in #292 introduces no work binding or new execution path.

```mermaid
flowchart TD
    Agent["Stable AgentRef"] --> Main["Personal Agent conversation if configured"]
    Agent --> W1["Work 1 · release readiness"]
    Agent --> W2["Work 2 · review"]
    Source["Project Session"] -->|"Explicit mention"| W1
    W1 --> S1["Execution Session 1"]
    W2 --> S2["Execution Session 2"]
    S1 --> T1["Turn 1 · inspect"]
    T1 --> T2["Turn 2 · recheck"]
    S2 --> T3["Independent review Turn"]
    W1 -->|"One card per work"| Main
    W1 -->|"Attributed result"| Source
```

- **Source Session** is where A delegates. Save its ID, history generation and optional `AgentTurnRef`. A wake starts a new Turn there.
- **Execution Session** is the dedicated primary Session where B performs this work. Later Turns reuse its ID.
- **Fixed conversation** is the [Personal Agent's](../feat-064-personal-agents/design.md) existing `conversation_session_id`, when configured. It may display the work card but never substitutes for a missing source.

A work card displays the source, latest result, authorized evidence and any blocker or pending user action. The UI renders it from the work and Session records.

| Boundary | Responsibility |
| --- | --- |
| Target selection | A structured `@Agent` selects an immutable `AgentRef`. Direct clients pass it in `agentWork/create`. In chat add `AgentMention { agent: AgentRef }` to [`AgentUserContent`](../../talos-rs/crates/common/types/src/agent_input.rs). Present the validated reference to the Kernel and bind it to the committed user input. Include it in the request fingerprint only when present. Preserve legacy hashes. Treat mentions as untrusted selections. Normalize the authenticated [local Computer alias](../../talos-rs/crates/orchestration/service/src/service/management_host.rs) before routing and hashing. Text cannot select a target. A mention alone authorizes neither a generated brief nor Swarm membership. |
| Session access | Recheck the authenticated user, Computer, Agent, Workspace, objective revision and permissions on creation, reuse, resume and management. Only the internal creation path in `SessionService` can create dedicated execution Sessions. Reject generic starts, forged bindings and unauthorized exact-ID access. |
| Worker admission | Extend [`AgentSessionContext`](../../talos-rs/crates/common/agent-protocol/src/context.rs) to carry the execution Session binding created by `SessionService`. Only `talos-service` may set it. Never accept a binding from client or Tool arguments. Persist its ID and scope on first admission. [Harness](../../talos-rs/crates/agent/harness/src/harness/context.rs) validates later scope and parent/root identity against Worker-local records. Ordinary Personal Agent requests still require the fixed conversation. Neither path inherits a Project or directory from a mention. Reject tasks requiring unavailable scope. The Worker never queries `talos-store` for work authorization. |
| Capacity | Existing [subagent limits](../../docs/architecture/RUNTIME_ARCHITECTURE.md#subagent-execution) apply within each tree. Limit concurrently admitted or reserved work Turns per user and Agent in `AgentWorkService`. Reserve the slot in a `talos-store` transaction before admission, count waiting and uncertain Turns, and release only on terminal settlement or proven non-admission. |
| Visibility and retention | Exclude dedicated execution Sessions from ordinary Session lists and counts before paging and from Dream Memory selection. Exclude delegated content from automatic [memory reflection](../../docs/architecture/MEMORY_ARCHITECTURE.md). Completion retains the Session for follow-up. On explicit deletion, stop new admissions, resolve any pending admission and cleanup, then call `retire_session` with the expected history cursor. Retain only required deduplication records after content removal. |

Propagate the optional `work_id` from the root `SessionRecord` through [`build_agent_session_context`](../../talos-rs/crates/orchestration/service/src/session/environment.rs) and every `from_saved_ids` reconstruction, including [history reads](../../talos-rs/crates/app/talos-worker/src/ingress/rpc_history.rs). Compare it in `saved_session`. Only the primary row stores the unique work ID. Resolve it through the root for children. Persist it in the Worker binding on first admission. Use the saved binding for history and `session_activity`. In `unadmitted_personal_child`, allow a dedicated primary before admission only after validating its service-issued binding. A child must match its saved root binding, Agent, parent and environment. Keep the fixed-root check for ordinary Personal Agent trees. Use the Agent's allowed workspace only. The first release does not grant access to a different project.

Apply the execution Session exclusion to `SessionQuery`, `summarize_sessions` and [Dream Memory scans](../../talos-rs/crates/app/talos-base/src/dream_memory_maintenance.rs). Use the work binding or delivery origin on the Worker to skip [automatic reflection](../../talos-rs/crates/app/talos-worker/src/memory_reflection.rs). Omit delivery-attributed Turns from Dream Memory transcripts in ordinary Sessions too, advancing `covers_until_seq` past skipped events.

Use [`TalosConfig`](../../conf/talos.yaml) for capacity limits. Proposed starting defaults are four active work Turns per user and Agent, 32 pending deliveries per target Session and eight automatic deliveries per chain. Keep the limits server-controlled and test each boundary.

A future Swarm coordinator can reference work IDs. Membership and board policy still govern visibility and addressing. No implicit private member channel.

## Example release readiness check

A release Agent knows the checklist for a repository. A user asks for the status of release A, explicitly delegates a check for release B and asks a Rust question. Read A without a model call in A, create B with a bounded brief and answer locally. If a release reference is ambiguous, ask about that part only. Use the work ID on a card reply before trying to match a release by name. Never dispatch on an ambiguous match.

In the later integration milestone, a configured repository event records an unavailable runner once. Repeated observations update evidence quietly. Recovery produces one meaningful update. A new commit invalidates earlier evidence. Show passed, failed, unassigned and never-run checks separately, including local real-model E2E. Neither a notice nor a successful check grants permission to rerun CI, merge or release.

Keep durable preferences in [`MEMORY.md`](../../docs/architecture/MEMORY_ARCHITECTURE.md), current revision and evidence in work state, and detailed execution in canonical history. [Runtime architecture](../../docs/architecture/RUNTIME_ARCHITECTURE.md) remains authoritative for Turn ownership, execution and recovery.
