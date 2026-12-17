# 2 · Work triggers and lifecycle events

[Agent Work](design.md) · [Owner #295](https://github.com/apilots/talos/issues/295) · [Transport #292](https://github.com/apilots/talos/issues/292) · [Outcome rules](outcome-rules.md)

## Why did A start a new Turn?

**B can send a message, or A can arrange its own follow-up.** Both paths use the same durable delivery and Turn admission. Inspect the operation that requested the Turn to tell them apart.

```mermaid
flowchart TD
    B["B chooses to send a message"] --> Send["Verify B and authorize the send"]
    Send --> Agent["Agent · B's identity and message reference"]
    Fact["B's committed AgentEvent"] --> Check{"Work criteria satisfied?"}
    Check -->|"Yes"| Done["WorkEventKind · Completed"]
    Done --> Wait{"A registered an eligible Wake?"}
    Wait -->|"Yes"| Claim["Claim A's outcome rule once"]
    Claim --> Auto["OutcomeRule · rule ID"]
    Wait -->|"No"| Passive["No automatic Turn"]
    Agent --> Q["Checked delivery to A"]
    Auto --> Q
    Q --> T["Admit a fresh Turn when eligible"]
```

| `WorkTriggerSource` | Business meaning | Verified reference |
| --- | --- | --- |
| `User` | A person requests work or selects a follow-up. | Authenticated `user_id` |
| `Agent` | An Agent chooses to send a message or delegate work during its Turn. | `agent` (`AgentRef`), message ID, `AgentTurnRef` and Tool call ID |
| `OutcomeRule` | A registered `WorkOutcomeRule` matched and its authorized `Wake` requests a new Turn. | Claimed `outcome_rule_id`, objective revision and matching outcome references |
| `Automation` (later) | A configured job directly requests execution. | Job and scheduled occurrence |
| `External` (later) | A verified integration requests work for an allowed repository, branch and event type. | Integration and external event ID |

The first delegation milestone uses `User`, `Agent` and `OutcomeRule`. Keep `Automation` and `External` in the design vocabulary for later integrations. Do not advertise unsupported sources or add placeholder jobs, webhooks or integration tables.

### Proposed contract

Reuse [`AgentRef`](../../talos-rs/crates/common/types/src/personal_agent.rs) and [`AgentTurnRef`](../../talos-rs/crates/common/types/src/subagent.rs). Use opaque string IDs at the API boundary. The two later sources stay out of the initial schema. Existing maintenance callbacks do not trigger work. As in `AgentEvent`, `occurred_at` is Unix seconds. Order events by committed sequence.

```rust
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum WorkTriggerSource {
    User { user_id: String },
    Agent { agent: AgentRef },
    OutcomeRule { outcome_rule_id: String },
}

struct WorkEvent {
    id: WorkEventId,
    work_id: WorkId,
    objective_revision: u64,
    kind: WorkEventKind,
    cause_id: Option<WorkEventId>,
    occurred_at: i64,
}
```

`AgentWorkService` derives the trigger from the authenticated `Actor`, verified `AgentCaller` or claimed `WorkOutcomeRule` with action `Wake`. Reject missing, forged or unknown values. Delivery, admission and history reference the [same saved request](recovery.md). An Agent forwarding a message is the requester. The message retains its original author. Ordinary Session traffic and Goal or Loop Turns keep their existing origins.

Recording a `WorkEvent` or [delivery receipt](communication.md) alone never requests a Turn. Neither needs a trigger field. Use `cause_id` for a preceding work event.

### Same result, different requests

These `session/history` examples show the `deliveryInput` field and follow [API conventions](../../docs/development/API.md). They show two independent cases. Both target A after A1 ends.

```json
[
  {
    "deliveryId": "delivery-b7",
    "triggerSource": {
      "type": "agent",
      "agent": { "nodeId": "embedded", "agentId": "b" }
    },
    "messageId": "message-b7"
  },
  {
    "deliveryId": "delivery-review",
    "triggerSource": {
      "type": "outcomeRule",
      "outcomeRuleId": "review-after-fix"
    },
    "objectiveRevision": 1,
    "outcomeEventId": "work-b-completed"
  }
]
```

- **B asks A to review.** B sends under an independent user request or obtains fresh approval for this return message under the [cycle checks](communication.md#causal-limits). Its message remains authored by B even if a schedule started B's Turn. Text such as “done” cannot prove completion or claim an outcome rule. Ordinary approval, scope, cycle and hop checks still apply.
- **A arranged a review in advance.** `AgentWorkService` verifies the result and claims A's registered `Wake`. B need not send a message. B remains the executor and the result retains its original author. Only the claimed rule permits this automatic return to the source Session.
- **A only requested a notice.** Display the verified result without an execution trigger. If the user later selects “Review”, that new request has source `User`.

## WorkEventKind and lifecycle

Each event records one change to `WorkRecord`. The enclosing `WorkEvent` supplies the event ID, work ID, objective revision, optional causal link and timestamp. The variant supplies only the data specific to that change.

```rust
pub enum WorkEventKind {
    Created,
    Revised,
    ReviewRequested { turn: AgentTurnRef },
    Started { turn: AgentTurnRef },
    Completed { result_ref: String },
    Failed { error_ref: String },
    Cancelled { reason: Option<String> },
}
```

| Variant | Fields | When to record it |
| --- | --- | --- |
| `Created` | None | `AgentWorkService` has committed the `WorkRecord` record. A retry of the same creation returns the existing item. |
| `Revised` | The enclosing `objective_revision` identifies the new objective. | Commit once per accepted revision after creation. |
| `ReviewRequested` | `turn` identifies the submitted answer. | A finished proposal awaits acceptance under `review`. No live Turn is suspended. |
| `Started` | `turn` identifies the first admitted Session and Turn. | Record once on first admission. Later Turns and resumes reuse the same work ID. |
| `Completed` | `result_ref` points to the verified result and its evidence. | The current objective's completion criteria are satisfied. |
| `Failed` | `error_ref` points to the recorded failure. | The failure is final for this objective. A pending safe retry leaves it open. |
| `Cancelled` | `reason` optionally explains the cancellation. | `TurnService` confirms the cancelled request was never admitted, or the Worker confirms cancellation and cleanup. A request to cancel alone leaves the work open. |

Resolve `result_ref` and `error_ref` within the work record at the event revision. They identify saved evidence or a sanitized failure, including pre-admission rejection without a Turn. Never dereference an arbitrary URL. Use the `ReviewRequested` event ID as `reviewEventId` and consume it once for that exact revision.

### Lifecycle diagram

Each work has one `Created` and at most one `Started`. Outcome and evidence belong to a specific objective revision. Revising the objective increments its revision on the same work and Session, invalidates pending actions for the old revision and restarts evaluation. Progress leaves the objective revision unchanged.

The diagram shows first admission and later reevaluation. A Turn can satisfy the objective without an intermediate milestone. A passive observation can enter reevaluation without admission.

```mermaid
flowchart TD
    C["Created"] -->|"First admission"| S["Started"]
    S --> O{"Next verified change"}
    C -->|"Final rejection or confirmed cancel"| Early{"Before admission"}
    Early -->|"Rejected"| F["Failed"]
    Early -->|"Cancelled"| X["Cancelled"]
    R["Revised"] -->|"Already started"| O
    R -->|"First admission"| S
    R -->|"Rejected or cancelled before first admission"| Early
    O -->|"Proposal awaits acceptance"| V["ReviewRequested"]
    V -->|"Accept"| D
    V -->|"Request changes"| R
    V -->|"Confirmed cancellation"| X
    O -->|"WaitingForInput"| I["Show live Session action"]
    I -->|"Action resolved or terminated"| O
    O -->|"Terminal"| T{"Confirmed outcome"}
    T -->|"Criteria met"| D["Completed"]
    T -->|"Final error"| F
    T -->|"Cancellation confirmed"| X
```

Before first admission, final rejection or confirmed cancellation skips `Started`. After a revision change, an already admitted Turn stays tied to its original revision until settlement. Its old action cannot approve a revised objective. Derive `waitingForInput` from the live execution Session. Resolution clears it immediately. No duplicate work event is needed. Defer milestone and external blocker events until the integration milestone.

Only **`Completed`, `Failed` and `Cancelled`** end an objective revision. Commit at most one terminal outcome per objective revision, including when completion races cancellation. Replay preserves the recorded outcome. A matching [outcome rule](outcome-rules.md) can act on the committed result. Retry a failed notification without repeating the action.

## Deriving a business outcome

The Worker records [`AgentEvent`](../../talos-rs/crates/common/agent-api/src/event.rs) for each Turn. `AgentWorkService` reads the committed events for the execution Session and records a `WorkEvent` only when the objective changes state. Keep the active Turn and pending action in their existing Session records.

```mermaid
flowchart TD
    F["AgentEvent, approval or verified check"] --> Check{"Current work binding and revision?"}
    Check -->|"No"| History["Historical evidence only"]
    Check -->|"Yes"| Kind{"What happened?"}
    Kind -->|"Typed action requested"| Approval["Show the pending user action"]
    Kind -->|"Retryable or waiting"| Update["Keep open, record meaningful changes"]
    Kind -->|"Final failure or confirmed cancellation"| Terminal["Record terminal outcome"]
    Kind -->|"Result or external evidence"| Criteria{"Completion criteria satisfied?"}
    Criteria -->|"Yes"| Terminal
    Criteria -->|"No or unknown"| Update
    Terminal --> Match["Evaluate matching outcome rules"]
    Update -->|"Later integration only"| Notice["Notify once per blocker occurrence"]
```

Share [`AgentEventReducer` and final answer extraction](../../talos-rs/crates/orchestration/service/src/subagent/projection.rs) with the subagent projection. Evaluate committed content before presentation truncation. Set the completion criteria at delegation. They determine whether the objective is complete. An outcome rule selects what to do once the outcome is known. A model cannot weaken `review` to `reply`. Free-text criteria guide the reviewer. They cannot decide a state transition.

| Completion criterion | Required evidence |
| --- | --- |
| `reply` | A committed, nonempty final assistant answer and `EndTurn` for the bound revision, with no outstanding dependency or action. The deliverable is the answer itself. |
| `review` | A submitted result and explicit acceptance by the authorized user for that result and revision. Show the pending decision on the card. Acceptance updates work state without waking the executor. Requesting changes revises the objective. |
| Configured check (later) | The named trusted source verifies every required check for the pinned resource revision. |

Reject unsupported criteria before dispatch. For a patch review wake, use `reply` when B owes a proposal for A to evaluate. This completes delivery of the proposal only. A verified fix requires a separate acceptance decision or configured evidence. Never make the reviewer wait for the very decision it needs to supply.

A missing result or an `AgentStopReason` of `OutputLimit` or `TransferUnresolved` leaves the objective unresolved. Surface missing evidence and a permitted next step on the card. Keep the work open until authorized follow-up, evidence or final disposition. No implicit retry, model judge or Goal activation.

- Skip maintenance compaction. It cannot start or advance delegated work.
- Deduplicate exact source facts separately from meaningful changes. Repeated polling observations with different event IDs but identical effective status produce no new user notice. A transition from unavailable to available can notify once, including after restart. Key a recovery notice by the resolved blocker occurrence, even when no progress event is warranted.
- Recheck permissions before sending, starting a Turn or showing evidence. Keep audit references on restricted records and expose only authorized fields to clients. Never put credentials, raw model transcripts or secrets in an event.

## External observations in a later milestone

A verified repository event can update the evidence for an objective without starting a Turn. Bind observations to the resource revision and use the source version or a fresh authoritative read to reject out-of-order updates. Deduplicate by integration and event ID before comparing the effective state.

Only configured repositories, branches, checks and event types can create or update proactive work. Reuse existing scheduling for configured jobs. The future `Automation` source identifies a job that explicitly requests work. It does not replace [AutomationTurnOrigin](../../talos-rs/crates/common/types/src/automation.rs) or turn maintenance callbacks into work. Goal owns pursuit of a Session objective, Loop owns periodic activation, and a `WorkOutcomeRule` acts once on a specific terminal outcome. Do not let a Loop tick and a work change independently wake the same Session for the same observation.
