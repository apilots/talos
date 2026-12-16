# 2 · Work events and source identity

[Agent Work](design.md) · [Owner #295](https://github.com/apilots/talos/issues/295) · [Transport #292](https://github.com/apilots/talos/issues/292) · [Continuation](continuation.md)

## One source per event

`WorkEvent.source` identifies **who acted**. `WorkEvent.kind` describes **what happened**. Each source carries the identity needed to verify it. A Turn locates an Agent action. A grant permits an operation. Neither becomes a sender.

```mermaid
flowchart TD
    U["User U authorizes a task"] --> A["Agent A sends message M"]
    A -->|"Message ID"| D["System records delivery of M"]
    D --> B["Agent B executes"]
    B --> F["Committed Turn fact for B"]
    F --> C["System records work completion"]
    C --> N["System posts a notice"]
    C --> W["System queues a continuation"]
    W --> A2["Agent A makes a new decision"]
```

### Proposed data contract

```rust
enum WorkEventSource {
    User { user_id: UserId },
    Agent { agent: AgentRef, turn: AgentTurnRef },
    System { component: SystemComponent },
    Automation { job_id: JobId },
    External { integration_id: IntegrationId },
}

struct WorkEvent {
    id: WorkEventId,
    work_id: WorkId,
    source: WorkEventSource,
    kind: WorkEventKind,
    cause_id: Option<WorkEventId>,
    occurred_at: Timestamp,
}
```

`WorkEventKind` carries the data specific to the change, such as a message ID, result reference or pending action. Keep ordering, objective revision, deduplication keys and authority references in the owning records described in [persistence](recovery.md). The event has one source on disk and on the wire. Reject absent, unknown or forged sources. Never infer identity from a message prefix.

| Action | `source` | What proves it |
| --- | --- | --- |
| U explicitly mentions B | `User` | Authenticated structured request |
| A delegates, asks a question or sends a follow-up | `Agent` | Admitted Agent, Session and Turn, plus the recorded invocation when applicable |
| The delivery service accepts A's message | `System` | Delivery receipt referencing A's immutable message |
| The work owner confirms B met the objective | `System` | Committed Worker cursor, execution binding and evidence for this revision |
| A registered follow-up wakes A | `System` | Authorized one-shot continuation and matching outcome |
| A scheduled check fires | `Automation` | Job and occurrence record |
| A repository reports a check | `External` | Authenticated integration and external event ID |

### Example — a message and its receipt

The following JSON excerpts show only the fields relevant to attribution. The receipt points to the original event through `cause_id`. Both reference the same immutable message in [#292](communication.md).

```json
[
  {
    "id": "e1",
    "source": {
      "type": "Agent",
      "agent": { "node_id": "local", "agent_id": "a" },
      "turn": { "session_id": "s1", "turn_id": "t1" }
    },
    "kind": { "type": "MessageSent", "message_id": "m1" }
  },
  {
    "id": "e2",
    "source": { "type": "System", "component": "SessionDelivery" },
    "kind": { "type": "DeliveryAccepted", "message_id": "m1" },
    "cause_id": "e1"
  }
]
```

Forwarding unchanged content preserves message `m1` and its author A. A rewrite gets a fresh message ID and the actual author's identity. A standalone Session send can exist without any work event. Use its immutable delivery reference when no earlier work event exists.

If a schedule starts a Turn and the Agent then sends a message, the schedule event has source `Automation` and the send has source `Agent`. The same rule applies when the target is another authorized Session owned by that Agent. Same-Session echoes remain forbidden. A status message from B alone cannot establish completion or authorize a wake.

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
- Map admitted execution to started, useful progress to progressed, pending input to input requested and verified outcomes to completed, failed or cancelled. Skip maintenance compaction. A failed attempt undergoing an existing safe retry is not a terminal work failure.
- Deduplicate exact source facts separately from meaningful changes. Repeated polling observations with different event IDs but identical effective status produce no new user notice. A transition from unavailable to available can notify once, including after restart.
- Authorization is checked against current policy at each effect. Keep audit references on restricted records and expose only authorized fields to clients. Never put credentials, raw model transcripts or secrets in an event.

## Event ingress and responsibility changes

```mermaid
flowchart TD
    U["Explicit user request"] --> G["Verify source and bound scope"]
    A["Agent-authored message"] --> G
    J["Worker settlement"] --> G
    T["Scheduled occurrence"] --> G
    X["Verified external event"] --> G
    G --> D{"Authorized and unseen?"}
    D -->|"No"| Stop["Reject or reuse receipt"]
    D -->|"Yes"| R{"Existing work or configured responsibility?"}
    R -->|"No"| Ignore["No work effect"]
    R -->|"Yes"| Change{"Meaningful change?"}
    Change -->|"No"| Quiet["Update observation only"]
    Change -->|"Yes"| Event["Commit WorkEvent and evaluate policy"]
```

Only configured repositories, branches, checks and event types can create or update proactive work. A configured schedule may reuse the existing automation clock. Goal owns pursuit of a Session objective, Loop owns periodic activation, and a continuation waits for a specific work outcome. One input must have a single activation owner. Do not let a Loop tick and a work change independently wake the same Session for the same observation.
