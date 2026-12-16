# 1 · Authorized Session communication

[Agent Work](design.md) · [Owner #292](https://github.com/apilots/talos/issues/292) · [Work event provenance](events.md) · [Acceptance](recovery.md)

## One boundary for reads and sends

```mermaid
flowchart TD
    L["Model"] --> T["session_list, session_read, session_send"]
    T --> B["Bind the active caller in talos-base"]
    R["Runtime or UI"] --> B
    B --> P["Resource access and communication scope"]
    P -->|"Deny"| X["No disclosure or effect"]
    P -->|"List or read"| H["Scoped canonical view"]
    P -->|"Send"| I{"Verified send intent?"}
    I -->|"No"| A["Request approval in source Turn"]
    A -->|"Approved and revalidated"| Q["Commit delivery and queue entry"]
    I -->|"Yes"| Q
    Q --> ACK["Return durable receipt"]
    Q --> D["Dispatch through normal Turn admission"]
```

Use the [AutomationControl port](../../talos-rs/crates/action/tools/src/automation_control.rs) as the dependency pattern. Model Tools call a narrow port, the [application adapter](../../talos-rs/crates/app/talos-base/src/application_automation_control.rs) supplies a verified caller and the service enforces policy. UI and Runtime use the same service directly. Any future CLI, Skill or ACP adapter goes through it too. A model never selects an owner, sender, grant, routing address, hop count, queue priority or provenance.

Record the authenticated sender once on the immutable message. A Tool call from Agent A stays attributed to A even when the user authorized it. Forward by message ID. A delivery receipt references the message without changing its author. Plain Session sends require no Agent Work types.

For [#295](events.md), preserve the checked origin across the queue boundary. An explicit send by B carries its message ID and verified Agent context. A reserved return to A carries a claimed continuation ID and wait revision. Only the work owner can request the latter. A Tool caller cannot set that origin, spend a registered wait or bypass cycle checks by pasting a continuation ID. A receipt alone cannot wake a Session.

| Operation | Input and output | Effect |
| --- | --- | --- |
| `session_list` | Authorized discovery scope and cursor → limited metadata and next cursor | Filter before paging. Exclude private work Sessions unless the work binding authorizes them. |
| `session_read` | Exact target and cursor → status or bounded canonical items, truncation and cursor | Never start a Turn, mutate the target, advance its read state or expose raw Provider transcripts, checkpoints or private artifacts. |
| `session_send` | One existing target, bounded input and stable caller request key → delivery ID, message ID, state and optional Turn ID | After authorization, queue durably and admit once through the existing Turn path. No implicit work creation or return subscription. |

Use [ResourceAccessService](../../talos-rs/crates/orchestration/service/src/access/service.rs) for ownership plus operation-specific authorization. Require the same authenticated user, permitted Computer, Workspace and Session, and the same Worker for this phase. Proposed default discovery is within the authorized project. An explicit reference can narrow or select a permitted target, never override access. Bind cursors to target, generation and scope, recheck every page and invalidate stale cursors. Use [Session history](../../talos-rs/crates/orchestration/service/src/history/service.rs) with a hard 10K-token maximum per item and a proposed 16K total response budget. Return references for larger evidence. Treat retrieved text as untrusted data.

Verify explicit intent for the exact send or obtain approval via the source Turn's `WaitingForInput` and `RespondUserAction`. Bind the decision to the target, payload hash and operation. Denial creates no delivery. Changing a reviewed payload requires a new request. Sending confers no authority to access the target's tools, credentials or unrelated history. The target independently enforces its grants.

## Reliable delivery

```mermaid
flowchart TD
    S["Authorized request"] --> K{"Existing scoped key?"}
    K -->|"Same hash"| Old["Return original receipt"]
    K -->|"Different hash"| Reject["Conflict"]
    K -->|"New"| Q["Queued and durable"]
    Q --> Gate{"Eligible and idle?"}
    Gate -->|"Busy"| Wait["Keep original order"]
    Wait -->|"Idle or recovery"| Gate
    Gate -->|"Revoked or stale"| Stop["Reject or cancel with reason"]
    Gate -->|"Yes"| Claim["Claim stable message ID"]
    Claim --> Admit["Submit queued message"]
    Admit -->|"Confirmed"| Done["Admitted with Turn ID"]
    Admit -->|"Unknown"| Check["Reconcile command and Worker receipt"]
    Check -->|"Confirmed"| Done
    Check -->|"Proven absent and retry allowed"| Q
```

Extend the current [in-memory queue](../../talos-rs/crates/orchestration/service/src/message_queue/service.rs) and [dispatch path](../../talos-rs/crates/orchestration/service/src/turn/service/message_queue.rs). One durable ordering and reservation authority covers User, Loop and accepted handoffs. Preserve existing Goal and Loop policy and occurrence identity. Use a trusted handoff or continuation origin distinct from `User` and `Loop` through preparation, admission and history. Prevent an internal message from entering ordinary user activation, steering, approval response or cancellation-reset paths.

- The owner stores a receipt keyed by `(user, source_session, source_generation, client_request_id)`. An adapter supplies a stable invocation key on Tool replay. Hash the canonical operation, authenticated sender, target and generation, payload, grant scope and any work/continuation binding. Resolve IDs once. Recheck caller access before returning an old receipt.
- Accept the immutable input, provenance, receipt and ordered queue entry in one transaction, then acknowledge. Queue-full or rejected writes cannot return accepted. An in-memory notification only reduces latency. A busy or approval-blocked target stays queued. Respect one active Turn, user priority over automatic continuations, cancellation fences and shutdown.
- Preserve `queued:{message_id}` through [Turn submission](../../talos-rs/crates/orchestration/service/src/turn/service.rs). Store the admitted Turn mapping durably before removing the entry. Lease expiry or command TTL expiry cannot establish absence. An unresolved claim remains pending reconciliation. Never replay external effects based on a missing ACK.
- Record a trusted chain ID, causal predecessor, visited addresses and remaining automatic send budget. Reject repeated targets including the sending Session and over-budget sends before enqueue. The reserved return to the original Session requires a single-use [continuation](continuation.md), bound to one result and grant. It cannot be used as a free-form reply, mint a fresh chain or reset its budget. Passive delivery consumes no hop.
- A target clear, deletion, changed ownership or revoked grant prevents future admission. A cancelled item stays visible as cancelled. Delivery of a report does not require an executable send.

#292 stops at the delivery receipt. [#295](https://github.com/apilots/talos/issues/295) assigns work meaning to a subset of deliveries. A standalone handoff remains valid without a work ID, work event or Agent Work dependency.
