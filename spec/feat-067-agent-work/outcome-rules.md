# 3 · Outcome rules and user decisions

[Agent Work](design.md) · [Owner #295](https://github.com/apilots/talos/issues/295) · [Events](events.md) · [Persistence](recovery.md)

A `WorkOutcomeRule` tells `AgentWorkService` what to do once a specific work revision reaches a given outcome. It binds that condition to one authorized action. For example, when B completes the proposal, wake A once to review it. Only `Wake` asks `TurnService` for a **new Turn in the source Session**.

The existing [`AgentContinuationRef`](../../talos-rs/crates/common/agent-api/src/continuation.rs) stays private to the Worker. It lets the Provider resume the **same Turn** after user input. Never store that reference on the work.

## A can finish its Turn before B starts

```mermaid
sequenceDiagram
    actor U as User
    participant A as Agent A
    participant W as AgentWorkService
    participant T as TurnService
    participant B as Agent B
    participant C as Agent C
    U->>A: Propose a fix, review evidence and report
    A->>W: Propose delegation to B and review
    W-->>U: Request exact approval via A’s pending action
    U->>T: Approve the pending action
    T->>A: Resume the same Tool call
    A->>W: Retry with the committed decision
    W-->>A: Work and outcome rule saved
    Note over A: A1 ends
    W->>T: Submit B's delivery
    T->>B: Start Turn in B's execution Session
    B-->>T: Committed proposal and evidence
    T-->>W: Reconcile B's result
    W->>T: Claim review once and submit Wake
    T->>A: Start A2 in the source Session
    A->>W: Propose delegation to C and summary
    W-->>U: Request new approval via A’s pending action
    U->>T: Approve the pending action
    T->>A: Resume the same Tool call
    A->>W: Retry with the committed decision
    W-->>A: Work and outcome rule saved
    Note over A: A2 ends
    W->>T: Submit C's delivery
    T->>C: Review supplied regression results
    C-->>T: Committed test assessment
    T-->>W: Reconcile C's result
    W->>T: Claim summary once and submit Wake
    T->>A: Start A3 in the source Session
    A-->>U: Report the fix and test outcome
```

The user authorized both delegations and both wakes. A1, A2 and A3 are distinct Turns in the same Session. The original `AgentTurnRef` records where the delegation began. A1 can end without keeping a model connection open or polling B. The fixed conversation can show a card where permitted. It cannot replace the source Session.

## Registration and response policy

The `create` action of `agent_work` takes a target Agent, bounded brief, completion criteria, selected evidence and proposed outcome actions. The Tool takes `AgentCaller` and the call ID from `ToolContext`. `AgentWorkService` checks the selected Agent against the committed mention and requests approval for the complete operation. Without a mention, the user must confirm the resolved Agent in that approval. Never infer an ID from a name. A retry returns the original work ID and execution Session. A saved delegation confirms the objective and chosen action. A [delivery receipt](communication.md) confirms enqueue. Worker admission confirms the Turn.

Use `list` and `read` for passive inspection. An `objective` change via `revise` checks the work ID and expected revision. In one transaction increment the objective revision, expire old decisions and rules, record `Revised`, register the newly authorized actions and record an intent for [delivery](communication.md) to the same execution Session. A plain send cannot revise work. Never carry over a consumed wake. A card choice that requests review in A targets the saved origin instead.

The example asks B for a proposal using supplied evidence, without repository access. The client passes the same fields without the Tool action tag. Optional `evidence` contains authorized message references. Optional `onCompleted`, `onFailed` and `onCancelled` select actions. Require `instruction` for `wake` and reject it for other actions. A reviews the patch and test evidence. The [completion criterion](events.md#deriving-a-business-outcome) identifies what B owes.

```json
{
  "action": "create",
  "agent": { "nodeId": "embedded", "agentId": "developer-b" },
  "completion": "reply",
  "task": "Return a proposed login fix and the available test evidence.",
  "onCompleted": {
    "action": "wake",
    "instruction": "Review the patch. If it satisfies the request, ask C to assess the supplied regression results."
  },
  "onFailed": { "action": "askUser" }
}
```

| Action | User-visible effect | Model execution in A |
| --- | --- | --- |
| `Record` | Update accessible work state quietly | None |
| `Notify` (default) | Highlight the attributed result or blocker on the card | None |
| `AskUser` | Show the result and offer review or a request for changes | Only a later explicit choice may submit new work |
| `Wake` | Queue the authorized next instruction with bounded evidence | One fresh Turn when eligible |

Store one `WorkOutcomeRule` value per terminal outcome on `WorkRecord` for the current objective revision. Each has an immutable ID and one authorized action. Omission defaults to `Notify` where allowed, otherwise `Record`. At settlement select the matching rule once. Record the applied rule ID against the terminal event and save any wake intent atomically. If capacity is exhausted, retain the terminal event and [retry the pending intent](recovery.md#local-ownership-and-atomicity). Refreshing a card has no side effects.

`TalosService` resolves `AgentRef` on the authorized local Computer before [exact approval](communication.md#one-boundary-for-reads-and-sends).

A claimed `Wake` creates an automatic execution request with [`WorkTriggerSource::OutcomeRule`](events.md). Its `outcomeRuleId` identifies the rule that requested the Turn. If A2 then delegates to C, C's request has source `Agent` with A’s identity. A user choosing a follow-up on an `AskUser` card initiates a `User` request.

A separate B → A message that passes [cycle checks](communication.md#causal-limits) can arrive before or after the wake. Preserve each operation's own identity and deduplication key. A message cannot claim an outcome rule, and handling a completion must never synthesize a second send on B's behalf. If the user only wants automatic review, register one wake and skip any redundant executable completion message.

`AskUser` is a card prompt. To request review in A, issue an explicit `turn/start` in the saved source Session. To request changes from B, use `agentWork/revise` with `objective`. Reuse the request ID on retry. Neither operation answers a suspended Tool call or accepts a proposal.

```mermaid
flowchart TD
    E["Verified work change"] --> R{"Is there an approved action for this outcome?"}
    R -->|"No"| P["Update work view only"]
    R -->|"Yes"| D{"Approved action"}
    D -->|"Record"| P
    D -->|"Notify"| N["Highlight the card once"]
    D -->|"AskUser"| Q["Show decision card"]
    Q -->|"User selects review"| U["Explicit turn/start in A"]
    D -->|"Wake"| G{"Source Session still authorized?"}
    G -->|"No"| S["Block or cancel with reason"]
    G -->|"Yes"| B["Build input within the token limit"]
    B -->|"OutcomeRule"| T["Submit through TalosService"]
    U -->|"User"| T
```

### Two different kinds of waiting

Render the [`PendingUserAction`](../../talos-rs/crates/common/types/src/user_action.rs) from `AgentPendingInput::UserAction`. Show the controls defined by its parameters. The card sends [`SubmitTurnInput::UserActionResponse`](../../talos-rs/crates/common/agent-api/src/turn_api.rs) for the original Session, Turn and action. [TurnService](../../talos-rs/crates/orchestration/service/src/turn/user_action_resume.rs) validates the response and the Worker resumes that Turn via `RespondUserAction`. For [`Message` waits](../../talos-rs/crates/agent/harness/src/harness/recording.rs), show a blocker with the original Session link and no approval controls. Other work can continue. Use forms for non-secret parameters and trusted sign-in for credentials, codes and passkeys.

```mermaid
sequenceDiagram
    actor U as User
    participant Card as Work card
    participant W as AgentWorkService
    participant T as TurnService
    participant B as Worker
    alt B has a live user action
        B-->>T: WaitingForInput
        T-->>W: PendingUserAction and AgentTurnRef
        W-->>Card: Show original request
        U->>Card: Approve or deny
        Card->>T: SubmitTurnInput via TalosService
        T->>B: RespondUserAction after validation
        B->>B: Verify action and resume the same Turn
    else B finished and a decision is optional
        W-->>Card: Show result and choices
        U->>Card: Request changes from B
        Card->>W: Revise objective via TalosService
        W->>T: Submit a new delivery intent
        T->>B: Start a new Turn when eligible
    end
```

## What survives history compaction

Keep the source `AgentRef`, Session ID and generation, originating `AgentTurnRef` if any, objective, evidence and [delivery chain](communication.md#causal-limits) on the work. Each rule retains just its ID, outcome, action, optional instruction and approval with its cancellation boundary. Reuse the work binding when constructing a wake.

An `outcome` change via `revise` compares the existing rule ID and replaces it with a fresh ID after authorization. Change `Wake` to `Record` to suppress it. Reject stale rules and edits after a terminal outcome. This never restarts B. A new objective invalidates unadmitted wakes from previous revisions. Unrelated messages change neither the objective nor its rules.

```mermaid
flowchart TD
    O["Original objective and next instruction"] --> Build["Assemble input for the new Turn"]
    S["Current work state and user corrections"] --> Build
    E["Attributed result and evidence references"] --> Build
    H["Selected canonical history"] --> Build
    Build --> Validate["Check scope, revision and token budget"]
    Validate --> New["New Turn in source Session"]
    New -->|"Read Tool available"| Read["Authorized read without waking B"]
```

Keep instructions separate from quoted Agent or external data. Proposed starting limits are 4,000 UTF-8 bytes per brief and 1,000 per result summary, subject to the total model input budget. Truncate with authorized evidence links only where the recipient can read them. If an Agent cannot read the linked evidence and needs it to proceed, keep the result on the card and explain why no Turn started. A's other conversation does not flow into B. If A is busy or waiting for approval, keep the wake queued without steering. Revalidate user corrections and cancellation after that wait. Stop if the source Session history generation changed.

## Waiting for several Agents in a later milestone

Phase one accepts a single target per delegation. Reject `All` until a batch registration API can atomically bind a nonempty set of work revisions to one action. The future rule must wait for all terminal results, including failure and cancellation, and expire on a revision change. No aggregate table, public variant or coordinator is required today.
