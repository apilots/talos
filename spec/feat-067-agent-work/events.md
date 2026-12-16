# 2 · Work events and producer identity

[Agent Work](design.md) · [Owner #295](https://github.com/apilots/talos/issues/295) · [Transport #292](https://github.com/apilots/talos/issues/292) · [Continuation](continuation.md)

## Every message and every event has an explicit producer

Three questions must have independent answers. Who produced this event? Who authored the message it carries? Which authority permits its effect? A user's grant to Agent A leaves A as the author of A's own message. A Runtime delivery receipt about that message belongs to Runtime. Neither event can impersonate the user.

```mermaid
flowchart TD
    U["User U grants a scoped task"] -->|"Authority reference"| A["Agent A authors message M"]
    A --> E["MessageSent by Agent A"]
    E --> D["DeliveryAccepted by Runtime"]
    D --> B["Agent B executes"]
    B --> F["Committed Turn fact for B"]
    F --> C["WorkCompleted by Runtime"]
    C --> N["Notification by Runtime"]
    C --> W["Continuation wake by Runtime"]
    W --> A2["Agent A authors next decision"]
```

### Proposed data contract

Use an explicit discriminated actor. Preserve the typed sender on #292 envelopes even if there is no associated work. Reuse the same identity representation in both layers. The following Rust sketches define required fields, independent of storage encoding.

```rust
enum Producer {
    User { user_id: UserId },
    Agent { agent: AgentRef, turn: AgentTurnRef, tool_call_id: Option<String> },
    Runtime { node_id: NodeId, component: RuntimeComponent },
    Automation { job_id: JobId, occurrence_id: String },
    External { integration_id: IntegrationId, principal_id: String },
}

struct WorkEventSource {
    producer: Producer,
    evidence: SourceEvidence,
}

struct WorkEvent {
    id: WorkEventId,
    work_id: WorkId,
    objective_revision: u64,
    sequence: u64,
    producer: Producer,
    source: WorkEventSource,
    kind: WorkEventKind,
    message: Option<MessageRef>,
    cause_id: Option<EventOrDeliveryId>,
    chain_id: ChainId,
    authorization_ref: Option<GrantRef>,
    occurred_at: Timestamp,
}

struct MessageRef {
    message_id: MessageId,
    author: Producer,
}
```

**Invariant** — `event.producer == event.source.producer` including stable identity, never just the actor kind. The trusted constructor takes the source once, projects its producer to the event header and exposes both on the wire. Store one canonical producer. Reject missing, mismatched or malformed identities at construction, decoding and replay. Never default an unknown sender to User, Agent or Runtime. Validate `message.author` against the immutable original message. A forward that introduces new content has a new ID, its actual author and a causal reference to the original.

`SourceEvidence` identifies what proves the event, independently of who produced it. Examples include a verified request, a bound Tool invocation and delivery ID, a Worker cursor and Turn, a continuation ID and trigger, an automation occurrence or a verified external event ID. Require the appropriate evidence for every variant. The authenticated account, acting Agent, execution subject, target Session and authorization grant are distinct. A bare Turn ID, text prefix or Agent display name proves none of them.

| Event | Both producer fields | Message author or execution subject | Proof |
| --- | --- | --- | --- |
| User explicitly mentions B | User U | U | Authenticated structured request |
| A calls `agent_delegate` or sends a follow-up | Agent A | A, even with a grant from U | Bound AgentRef, Session, Turn and invocation |
| Runtime forwards A's unchanged message | Runtime on the owning node | Original author A | Immutable delivery and predecessor |
| B sends a permitted question or update | Agent B | B | B's bound Turn and authorized route |
| Work completion derived from B's execution | Runtime settlement handler | Execution subject B, optional result authored by B | Committed cursor and objective revision |
| Automatic wake in A's Session | Runtime continuation handler | Runtime wake instruction, referenced B result retains B's authorship | One-shot continuation and matching observation |
| Scheduled check or repository event | Automation job or verified external principal | Originating job or integration | Occurrence ID or authenticated source event |

Agent-authored messages are first-class. An Agent writing to another authorized Session it owns still has producer `Agent`. The same-Session echo rule and communication policy still apply. When a Tool call originates in a Turn started by automation, its author is the acting Agent. The automation occurrence remains in the cause chain. An Agent cannot forge a completion, approval, user message or system wake by choosing the text. Reports may say “B finished” while preserving Runtime as the event producer and B as the executor.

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
    U["Explicit user request"] --> G["Verify producer and bound scope"]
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
