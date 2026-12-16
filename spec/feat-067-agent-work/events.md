# 2 · Work triggers and lifecycle events

[Agent Work](design.md) · [Owner #295](https://github.com/apilots/talos/issues/295) · [Transport #292](https://github.com/apilots/talos/issues/292) · [Continuation](continuation.md)

## Why did A start a new Turn?

**B can send a message, or A can arrange its own follow-up.** Both paths use the same Session queue. Inspect the operation that requested the Turn to tell them apart.

```mermaid
flowchart TD
    B["B chooses to send a message"] --> Send["Verify B and authorize the send"]
    Send --> Agent["Agent · B's identity and message reference"]
    Fact["B's committed execution facts"] --> Check{"Work criteria satisfied?"}
    Check -->|"Yes"| Done["WorkEventKind · Completed"]
    Done --> Wait{"A registered an eligible Wake?"}
    Wait -->|"Yes"| Claim["Claim A's continuation once"]
    Claim --> Auto["Continuation · registered ID"]
    Wait -->|"No"| Passive["No automatic Turn"]
    Agent --> Q["Checked Session queue for A"]
    Auto --> Q
    Q --> T["Admit a fresh Turn when eligible"]
```

| `WorkTriggerSource` | Business meaning | Verified reference |
| --- | --- | --- |
| `User` | A person requests work or selects a follow-up. | Authenticated request and user ID |
| `Agent` | An Agent chooses to send a message or delegate work during its Turn. | AgentRef and immutable message linked to the originating Session, Turn and invocation |
| `Continuation` | A previously registered follow-up requests a Turn when its condition is met. | Claimed continuation ID, wait revision and matching outcome references |
| `Automation` | A configured job directly requests execution. | Job and scheduled occurrence |
| `External` | A verified integration directly requests work within a configured responsibility. | Integration and external event ID |

### Proposed contract

```rust
enum WorkTriggerSource {
    User(UserId),
    Agent(AgentRef),
    Continuation(ContinuationId),
    Automation(JobId),
    External(IntegrationId),
}

struct WorkEvent {
    id: WorkEventId,
    work_id: WorkId,
    kind: WorkEventKind,
    cause_id: Option<WorkEventId>,
    occurred_at: Timestamp,
}
```

Bind one `WorkTriggerSource` to each executable Agent Work request. Persist it with the dispatch intent and preserve it through enqueue, admission and recovery. Resolve the associated evidence from the referenced records. The trusted adapter derives the source. Reject missing, unknown or forged values. A grant authorizes an effect and a Turn supplies execution context.

`WorkEventKind` describes what happened to the work, including progress, completion, failure and cancellation. A lifecycle fact can exist with **zero** execution requests. Keep its evidence, revision and deduplication key in the [work records](recovery.md). A [Session delivery receipt](communication.md) describes transport. Neither a receipt nor a completion fact needs a trigger field. Preserve authorship on the immutable message. Use `cause_id` for a preceding work event and retain the full outcome set on an `All` wait.

### Same result, different requests

These illustrative dispatch excerpts show two independent cases. Both target A after A1 ends.

```json
[
  {
    "target_session_id": "session-a",
    "trigger_source": {
      "type": "Agent",
      "agent": { "node_id": "local", "agent_id": "b" }
    },
    "message_id": "message-b7"
  },
  {
    "target_session_id": "session-a",
    "trigger_source": {
      "type": "Continuation",
      "continuation_id": "review-after-fix"
    },
    "outcome_event_ids": ["work-b-completed"]
  }
]
```

- **B asks A to review.** B explicitly invokes a permitted send. Its message remains authored by B even if a schedule started B's Turn. Text such as “done” cannot prove completion, satisfy a wait or claim a continuation. Ordinary approval, scope, cycle and hop checks still apply.
- **A arranged a review in advance.** The work owner verifies the result and claims A's registered `Wake`. B need not send a message. B remains the executor and the result retains its original author. Only the claimed continuation can use the reserved return route.
- **A only requested a notice.** Display the verified result without an execution trigger. If the user later selects “Review”, that new request has source `User`.

## WorkEventKind and lifecycle

Each event records one change to a work item. The enclosing `WorkEvent` supplies the event ID, work ID, optional causal link and timestamp. The variant supplies only the data specific to that change.

```rust
pub enum WorkEventKind {
    Created,
    Started { turn: AgentTurnRef },
    Progressed { summary: String },
    InputRequested { turn: AgentTurnRef, action_id: String },
    Blocked { reason: String },
    Completed { result_ref: String },
    Failed { error_ref: String },
    Cancelled { reason: Option<String> },
}
```

| Variant | Fields | When to record it |
| --- | --- | --- |
| `Created` | None | The owner has durably created the work item. A retry of the same creation returns the existing item. |
| `Started` | `turn` identifies the first admitted Session and Turn. | Record once on first admission. Later Turns and resumes reuse the work item. |
| `Progressed` | `summary` gives a bounded, user-visible description of the change. | Record a meaningful milestone. Repeated observations and token deltas add no event. |
| `InputRequested` | `turn` and `action_id` identify the exact pending action. | The execution needs user input or approval. Only the matching live action can resume that Turn. |
| `Blocked` | `reason` explains the unmet condition. | An external dependency prevents progress, such as an unavailable CI runner. |
| `Completed` | `result_ref` points to the verified result and its evidence. | The current objective's completion criteria are satisfied. |
| `Failed` | `error_ref` points to the recorded failure. | The failure is final for this objective. A pending safe retry leaves it open. |
| `Cancelled` | `reason` optionally explains the cancellation. | The owner confirms cancellation. A request to cancel alone leaves the work open. |

### Lifecycle diagram

The diagram shows possible events for one objective revision. Decision nodes evaluate the next fact. A work item can finish directly after `Started` without a progress event.

```mermaid
flowchart TD
    C["Created"] -->|"First admission"| S["Started"]
    S --> O{"Next verified change"}
    O -->|"Milestone"| P["Progressed"]
    O -->|"Pending action"| I["InputRequested"]
    O -->|"Dependency unavailable"| B["Blocked"]
    P --> O
    I -->|"Action resolved"| O
    B -->|"Dependency restored"| O
    O -->|"Terminal"| T{"Confirmed outcome"}
    T -->|"Criteria met"| D["Completed"]
    T -->|"Final error"| F["Failed"]
    T -->|"Cancellation confirmed"| X["Cancelled"]
```

A final failure or confirmed cancellation can also end work before admission or during either wait. Skip `Started` if no Turn was admitted. Resolving an action or clearing a blocker allows reevaluation without creating a synthetic `Started` or `Progressed` event.

Only **`Completed`, `Failed` and `Cancelled`** are terminal. Commit at most one terminal outcome per objective revision, including when completion races cancellation. Replay preserves the recorded outcome. A [continuation](continuation.md) may react to it, and a failed notification retries delivery alone.

## Deriving a business outcome

Keep [`AgentEvent`](../../talos-rs/crates/common/agent-api/src/event.rs) as the canonical runtime fact. `WorkEvent` describes the work change inferred from evidence. The UI may project it as `AgentActivity`. No second execution reducer or optional reporting Tool determines correctness.

```mermaid
flowchart TD
    F["Committed fact"] --> Check{"Current work binding and revision?"}
    Check -->|"No"| History["Historical evidence only"]
    Check -->|"Yes"| Kind{"What happened?"}
    Kind -->|"Input requested"| Approval["Project original action reference"]
    Kind -->|"Retryable or waiting"| Update["Record progress or blocker"]
    Kind -->|"Final failure or confirmed cancellation"| Terminal["Record terminal outcome"]
    Kind -->|"Turn finished normally"| Goal{"Completion criteria satisfied?"}
    Goal -->|"Yes"| Terminal
    Goal -->|"No or unknown"| Update
    Terminal --> Match["Evaluate pending continuations"]
    Update -->|"Explicit blocker trigger only"| Match
```

- Model output can propose a result. The owner checks the expected revision, required evidence, pending actions and dependencies. A bounded one-reply task can finish with a committed answer. A release checklist needs evidence for its exact commit. A normal stop with missing evidence remains open or blocked.
- Skip maintenance compaction. It cannot start or advance a work item.
- Deduplicate exact source facts separately from meaningful changes. Repeated polling observations with different event IDs but identical effective status produce no new user notice. A transition from unavailable to available can notify once, including after restart.
- Authorization is checked against current policy at each effect. Keep audit references on restricted records and expose only authorized fields to clients. Never put credentials, raw model transcripts or secrets in an event.

## Event ingress and responsibility changes

```mermaid
flowchart TD
    U["Explicit user request"] --> G["Verify evidence and scope"]
    A["Agent-authored message"] --> G
    J["Committed execution fact"] --> G
    T["Scheduled occurrence"] --> G
    X["Verified external event"] --> G
    G --> D{"Authorized and unseen?"}
    D -->|"No"| Stop["Reject or reuse receipt"]
    D -->|"Yes"| R{"Existing work or configured responsibility?"}
    R -->|"No"| Ignore["No work effect"]
    R -->|"Yes"| Change{"Meaningful change?"}
    Change -->|"No"| Quiet["Update observation only"]
    Change -->|"Yes"| Event["Commit work fact and evaluate policy"]
```

Only configured repositories, branches, checks and event types can create or update proactive work. A configured schedule may reuse the existing automation clock. Goal owns pursuit of a Session objective, Loop owns periodic activation, and a continuation waits for a specific work outcome. One input must have a single activation owner. Do not let a Loop tick and a work change independently wake the same Session for the same observation.
