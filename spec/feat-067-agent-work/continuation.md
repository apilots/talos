# 3 · Work continuation and user experience

[Agent Work](design.md) · [Owner #295](https://github.com/apilots/talos/issues/295) · [Events](events.md) · [Persistence](recovery.md)

## A can finish its Turn before B starts

```mermaid
sequenceDiagram
    actor U as User
    participant A as Agent A
    participant W as Agent Work
    participant B as Developer B
    participant C as Tester C
    U->>A: Fix, review, test and report
    A->>W: Delegate to B and register review
    W-->>A: Durable receipt
    Note over A: A1 ends
    W->>B: Admit work in B's execution Session
    B-->>W: Committed fix and evidence
    W->>W: Verify result and claim review once
    W->>A: Queue review via Continuation
    Note over A: A2 reviews the fix
    A->>W: Delegate to C and register summary
    W-->>A: Durable receipt
    Note over A: A2 ends
    W->>C: Admit regression check
    C-->>W: Committed test results
    W->>A: Queue summary via Continuation
    Note over A: A3 inspects evidence
    A-->>U: Report the fix and test outcome
```

This trace assumes the user's grant covers each delegation. The original Turn is an audit link. A wake creates a **new Turn in the exact originating Session**, which could itself be a work Session. The receiving Agent's main conversation gets a card only where authorized. It never silently replaces a missing source. The trace requires no live parent Turn, blocked Future, open model connection or periodic model request.

## Registration and response policy

`agent_delegate` accepts a target Agent, bounded brief, completion criteria, selected evidence and proposed outcome actions. Runtime binds the caller, validates each action against explicit intent or an existing scoped grant and persists the work and wait before dispatch. Use `agent_work_list` and `agent_work_read` for passive inspection. Follow-up resolves a work ID through the owner and reuses the bound execution Session via [#292](communication.md).

```json
{
  "agent": "developer-b",
  "task": "Fix the login regression and provide the patch and test evidence.",
  "on_completed": {
    "action": "wake",
    "instruction": "Review the patch. If it satisfies the request, arrange regression testing."
  },
  "on_failed": { "action": "ask_user" }
}
```

| Action | User-visible effect | Model execution in A |
| --- | --- | --- |
| `Record` | Update accessible work state quietly | None |
| `Notify` (default) | One attributed result or blocker with a drill-down link | None |
| `AskUser` | Show the result and choices such as review, request more information or stop | Only a later explicit choice may submit new work |
| `Wake` | Queue the authorized next instruction with bounded evidence | One fresh Turn when eligible |

Only `Wake` creates an automatic execution request with [`WorkTriggerSource::Continuation`](events.md). The registered condition selects the outcome to wait for. The continuation ID identifies why A starts again. If A2 then delegates to C, C's request has source `Agent(A)`. A user choosing a follow-up on an `AskUser` card initiates a `User` request.

An independently authorized message from B can reach A before or after the registered wake. Preserve each operation's own identity and deduplication key. A message cannot claim the wait, and handling a completion must never synthesize a second send on B's behalf. If the user only wants automatic review, register one wake and skip any redundant executable completion message.

A model can request a narrower action. It cannot grant itself a wake, new scope or additional delegation. A business question after completion belongs to the work card. A live tool approval remains bound to the exact original Session, Turn and action through [user action resume](../../talos-rs/crates/orchestration/service/src/turn/user_action_resume.rs). An unrelated work item can continue. Use a form for non-secret parameters and a trusted sign-in surface for credentials, codes and passkeys.

```mermaid
flowchart TD
    E["Verified work change"] --> R{"Matching current wait?"}
    R -->|"No"| P["Update work view only"]
    R -->|"Yes"| D{"Approved action"}
    D -->|"Record"| P
    D -->|"Notify"| N["Write attributed notice"]
    D -->|"AskUser"| Q["Show decision card"]
    Q -->|"User selects follow-up"| U["New scoped user request"]
    D -->|"Wake"| G{"Origin still authorized?"}
    G -->|"No"| S["Block or cancel with reason"]
    G -->|"Yes"| B["Build bounded input"]
    B -->|"Continuation"| T["Normal Session queue"]
    U -->|"User"| T
```

### Two different kinds of waiting

```mermaid
sequenceDiagram
    actor U as User
    participant Card as Work card
    participant W as Agent Work
    participant B as Execution Session B
    alt B has a live user action
        B->>W: WaitingForInput with Turn and action IDs
        W->>Card: Show origin, purpose and target
        U->>Card: Approve or deny
        Card->>B: RespondUserAction with exact binding
        B->>B: Recheck active action and cancellation
    else B finished and a decision is optional
        W->>Card: Show result and next choices
        U->>Card: Select follow-up
        Card->>W: New authorized request for this work
        W->>B: Queue fresh Turn if authorized
    end
```

## What survives history compaction

Persist `WorkContinuation` with its ID, original Agent and Session generation, optional source work and objective revision, originating Turn if any, exact target work revisions, outcome condition, action, bounded next instruction, authority reference, chain and remaining budget. Distinguish objective revision from row version. Routine progress increments the row version only. Changing the goal invalidates pending instructions tied to an earlier objective.

```mermaid
flowchart TD
    O["Original objective and next instruction"] --> Build["Assemble continuation input"]
    S["Current work state and user corrections"] --> Build
    E["Attributed result and evidence references"] --> Build
    H["Selected canonical history"] --> Build
    Build --> Validate["Check scope, revision and token budget"]
    Validate --> New["New Turn in origin Session"]
    New -->|"More evidence needed"| Read["Authorized read without waking B"]
```

Keep instructions separate from quoted Agent or external data. Proposed starting limits are 4K tokens per brief and 1K per result summary, subject to the total model input budget. Truncate with evidence links. A's other conversation does not flow into B. If A is busy or waiting for approval, keep the wake queued without steering. Revalidate user corrections and cancellation after that wait. Stop if the original generation has been cleared.

## Waiting for several Agents

```mermaid
flowchart TD
    A["A registers All for B, C and D"] --> B["Backend B"]
    A --> C["Frontend C"]
    A --> D["Deployment D"]
    B --> Store["Persist outcome by work and revision"]
    C --> Store
    D --> Store
    Store --> All{"All expected outcomes terminal?"}
    All -->|"No"| Idle["Wait without calling A"]
    All -->|"Yes"| Claim["Claim one pending continuation"]
    Claim --> Summary["Admit one summary Turn in A"]
```

Support `One` and `All` first. Freeze membership before fan-out. Read already committed outcomes when registering and evaluate again after each relevant change. Serialize the last-result check and the pending-to-enqueued transition in storage. Concurrent final results, duplicates and restarts must select the same logical wake. Key it by continuation ID and wait revision, independent of the last arriving event.

For `All`, report completed, definitively failed and confirmed cancelled outcomes separately. A blocker is nonterminal. A rejected dispatch must yield a visible disposition, never an invisible missing member. Cancellation of the source work suppresses automatic continuation even if all children later finish. An explicitly configured blocker notification uses a separate one-shot rule. It cannot consume a later completion rule. No general DAG or Swarm scheduling is required.
