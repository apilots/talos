# Agent Work and authorized Session communication

**feat-067 · Draft · 2026-12-16** · [Baseline f441fc1](https://github.com/apilots/talos/commit/f441fc1f754840f2492b45bb30a30238725f4f63) · [Registry](../REGISTRY.md)

An Agent can delegate work, end its Turn, and later act on a result in the right conversation. The user can still ask unrelated questions, correct the objective or cancel while the other Agent works. No model polls for completion. The design below describes proposed behavior.

## Ownership and delivery order

| Issue | Owns | Dependency |
| --- | --- | --- |
| [#292 · Session communication](https://github.com/apilots/talos/issues/292) | Discover and read authorized Sessions, send to one existing Session, persist acceptance, recover admission and carry provenance | Existing Session, History, queue, policy and Turn services. Can ship independently. |
| [#295 · Agent Work](https://github.com/apilots/talos/issues/295) | Bind independent work Sessions, delegate, decide completion, attribute events, continue, aggregate, report and route approvals | Uses #292's checked service and durable delivery. Does not depend on model Tool availability or Swarm. |
| [#279 · Swarm](https://github.com/apilots/talos/issues/279) | Team membership, coordination, board visibility, ownership, integration and independent verification | Parallel design. Integration consumes #295 work bindings, events and wake-ups over #292 delivery. |

Prioritize a working Agent path. First deliver the #292 primitives needed to send and recover. Then demonstrate A delegating to B and receiving one result after A exits. Add conditional continuation, multiple results and responsibility events. The rest of the #292 Tool surface can proceed alongside that work. No single-Session Swarm design, team workflow engine or general message bus belongs in this change.

### Reading guide

| Sub-spec | Questions and diagrams |
| --- | --- |
| [1 · Session communication](communication.md) | Who can read or send? How do Tool, UI and Runtime calls converge? How do busy Sessions and lost acknowledgements recover? |
| [2 · Work triggers and lifecycle events](events.md) | Why did a Turn start? How does an Agent message differ from a registered continuation? |
| [3 · Continuation and user experience](continuation.md) | How does A wake after its Turn ends? What if B needs approval or several Agents finish together? |
| [4 · Persistence and acceptance](recovery.md) | Who commits each record? Which failure windows, permissions, causal loops and recovery cases must tests cover? |

## Architecture

```mermaid
flowchart TD
    UI["Desktop, TUI, mobile or web"] --> Host["Authenticated product entry"]
    Host --> Work["Agent Work service"]
    Host --> Comm["Session communication service"]
    Model["Model Tool call"] --> Port["Trusted caller adapter"]
    Port --> Work
    Port --> Comm
    Work -->|"Delegate or continue"| Comm
    Comm --> Access["Check actor, scope and target"]
    Access -->|"Read"| History["Canonical history"]
    Access -->|"Send"| Queue["Durable Session queue"]
    Queue --> Turn["Existing Turn admission"]
    Turn --> Harness["Worker Harness and Provider"]
    Harness --> Journal["Committed Worker facts"]
    Journal --> Handler["Work event handler"]
    Handler --> State["Work, events and continuations"]
    State -->|"Claimed continuation"| Comm
    State -->|"Report only"| Timeline["Authorized Timeline or card"]
    Timeline --> UI
```

One Worker owns a work item and all participating execution Sessions in phase one. Start with the co-located product host and embedded Worker. Keep the coordination logic next to the Agent, with product APIs adapting the same checked local operations. A remote client can control this host. A central Server handles authentication, directory and forwarding. Local coordination makes zero central requests and requires no additional Provider interface. A standalone Worker needs the same durable local capabilities before advertising support. Reject cross-Worker delegation explicitly. Never reroute to another Computer.

### Identity and execution

```mermaid
flowchart TD
    Agent["Stable AgentRef"] --> Main["Fixed main Session"]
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

- `WorkTriggerSource` identifies why execution was requested. An explicit message from B uses `Agent(B)`. A wake arranged earlier by A uses `Continuation(id)`, even when B supplied the result. `WorkEventKind` records lifecycle facts independently. Completion alone never starts a Turn. See [the two paths](events.md).
- Use `AgentWork` across Agent types. Preserve [existing Personal Agent constraints](../feat-064-personal-agents/design.md) where applicable. The fixed main conversation remains the user's contact point. A short question can finish there.
- Bind each work item to one dedicated execution Session with the same stable Agent identity. Record the originating Session, its history generation and optional Turn separately. A card reply resolves the work ID, never the latest conversation or a mutable name.
- A work Session is a primary tree root with an internal work purpose. Only trusted creation may register it. Verify the durable owner, Computer, Agent, Workspace, Session and work binding at admission and on reuse. Keep generic creation and default discovery closed to that purpose. Never accept a client-supplied purpose as proof.
- [Harness context resolution](../../talos-rs/crates/agent/harness/src/harness/context.rs) checks the fixed conversation and currently compares a personal child's tree root to that conversation. Validate children of a work root against the admitted work binding and parent scope. Preserve ordinary fixed-root rejection, nested child ownership and existing tree limits. Count active work across roots under an Agent budget.
- A structured `@Agent` selects an authorized stable identity. Plain text from a page, transcript or model cannot create that intent. Ordinary mentions never start Swarm. A future Swarm coordinator and its assigned tasks can reference isolated Agent Work items by ID. Board rules still govern visibility and addressing. No implicit private member channel.

## Product walkthrough

A release Agent knows the checklist for a repository. A user asks for the status of release A, explicitly delegates a check for release B and asks a Rust question. Read A without a model call in A, create B with a bounded brief and answer locally. If a release reference is ambiguous, ask about that part only. A card reply outranks a resource match, and an ambiguous match never dispatches.

A configured repository event records an unavailable runner once. Repeated observations update evidence quietly. Recovery produces one meaningful update. A new commit invalidates earlier evidence. Show passed, failed, unassigned and never-run checks separately, including local real-model E2E. Neither a notice nor a successful check grants permission to rerun CI, merge or release.

Keep durable preferences in `Memory.md`, current revision and evidence in work state, and detailed execution in canonical history. [Runtime architecture](../../docs/architecture/RUNTIME_ARCHITECTURE.md) remains authoritative for Turn ownership, execution and recovery. `AgentActivity` may label the UI projection. The only runtime `AgentEvent` is the [existing type](../../talos-rs/crates/common/agent-api/src/event.rs).

## Execution topology

```mermaid
flowchart TD
    Local["Local UI"] --> Host["Co-located product host"]
    Remote["Remote UI"] --> Gateway["Server authentication and forwarding"]
    Gateway --> Host
    Host --> Owner["Worker A · Agent Work owner"]
    Owner --> Bind["Work bindings and pending effects"]
    Owner --> SA["Execution Session A"]
    Owner --> SB["Execution Session B"]
    Owner -->|"Reject in phase one"| Other["Worker B"]
```

If remote execution is added later, route to the authenticated destination owner and require its durable receipt before claiming acceptance. A source outbox can retain pending requests. Transport only bounded messages and authorized artifact references. Never treat local file paths as portable or duplicate an execution journal on the Server.
