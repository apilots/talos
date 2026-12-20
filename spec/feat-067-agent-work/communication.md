# 1 · Authorized Session communication

[Agent Work](design.md) · [Owner #292](https://github.com/apilots/talos/issues/292) · [Work event provenance](events.md) · [Acceptance](recovery.md)

## One boundary for reads and sends

The Kernel `session` Tool runs entirely on the current Worker. It needs no Server connection, product resource callback or access to the product database. Use the [Worker-owned worktree Tool](../../talos-rs/crates/app/talos-worker/src/worktree.rs) as a wiring example. Keep the Tool schema in `talos-tools` and inject a local implementation from `talos-worker`.

```mermaid
flowchart TD
    Tool["Kernel session Tool"] --> Local["Worker Session operations"]
    Local --> List["Local execution Session index"]
    Local --> Read["WorkerExecutionHistory"]
    Local --> Send["Worker delivery reservation"]
    Send --> Admit["Worker admission"]
    Client["Authenticated client"] --> Service["TalosService"]
    Service -->|"Authorized library call or Worker RPC"| Local
    Work["AgentWorkService"] -->|"Durable intent"| Send
```

- **Local scope.** Derive the account and invocation from the active caller binding in the Worker. Both discovery and reading cover all ordinary primary Sessions owned by this account in the local execution store, across workspaces and projects. Child and dedicated work Sessions remain accessible through their respective tools. Never trust a supplied owner, routing hint, trigger or permission. Enforce isolation independently of the permission mode.
- **User interaction.** External execution policy decides whether to allow, deny or request confirmation. The Tool has no separate approval mode. Listing and reading need no prompt. Questions and forms collect feedback and cannot issue grants. When policy requires confirmation, bind it to the exact invocation, target, generations and payload. Resume only with matching committed proof, consume once with the write and reject changed or missing proof.
- **Client and work operations.** Clients keep the existing authenticated Gateway and product visibility checks. Client sends enter the target Worker's delivery path. Work delegation and revision keep their [exact approval contract](outcome-rules.md#registration-and-response-policy). Only a claimed outcome rule can request an automatic wake. These callers never supply a user's access token as a background credential.

### Selected machine

Follow [Worker ownership](../refactor-053-worker-ownership/design.md). For client Session operations the Server authenticates, checks access, resolves the selected machine and routes the request. It may wake a managed Worker through the existing lifecycle path. Waking a machine grants no Session access and starts no Turn. Embedded library calls and authenticated standalone RPC reach the same Worker Agent operations for `session/send` and `session/history`. The model calls its current Worker directly.

Require the same account and ordinary primary Sessions on that one machine for the caller Session, any forward source and the destination. Direct client text needs only a destination. Reject cross-machine references and unavailable or unproven bindings without fallback to another Worker. Recheck local scope on replay and before admission. Resolve history attribution on the selected Worker under the same visibility and generation checks. An inaccessible source cannot authorize a forward or disclose private provenance.

### Session operations

Keep the existing client list and history contracts unchanged. Add `session/send` to the client API with `clientRequestId` and the send arguments below. A direct text send has no source Session. Derive a forward’s content source from `turn.sessionId` and a Tool’s calling Session from `AgentCaller`. Use the same receipt format as the Tool. Clients continue using `session/list` and `session/history`. The proposed `session` Tool uses a tagged `action` with these variants. The table uses [wire field names](../../docs/development/API.md). An optional field ends in `?`. The runtime supplies trusted context and the retry key separately.

| Action | Arguments | Result |
| --- | --- | --- |
| `list` | `projectId?`, `cursor?`, `limit?` | `data` of authorized {`sessionId`, `hasActiveTurn`}, `nextCursor` |
| `read` | `sessionId`, `cursor?`, `limit?` | `data` of {`turn`, `messageId`, `role`, `text`, `truncated`}, `nextCursor`, `activeTurn` |
| `send` | `sessionId`, one tagged input of text or a reference to {`turn`, `messageId`} | Receipt with `deliveryId`, `messageId` and a tagged status |

Use `AgentTurnRef` for `turn`. Project only the permitted role and text from [`AgentMessage`](../../talos-rs/crates/common/agent-api/src/message.rs) and the active state from [`SessionActiveTurnStatus`](../../talos-rs/crates/common/agent-api/src/event.rs). A forward resolves its reference under read authorization. No raw history or private Tool arguments cross this boundary.

A receipt is `pending` until admission is known, `admitted` with an `AgentTurnRef`, or `rejected` with a safe reason after definitive non-admission. An authorized replay finds a pending reservation or reconstructs admission from the target input. After definitive rejection or a target history clear, the same key may send again under the [replay rules](#queue-lifetime-and-replay). Before acceptance use existing [`ErrorCode`](../../talos-rs/crates/infra/error/src/lib.rs) values such as `InvalidRequest`, `PermissionDenied` and `IdempotencyConflict`. Sending never creates work or registers a rule.

### Local discovery and history

Implement `list` first. Use [WorkerExecutionStore](../../talos-rs/crates/agent/store/src/execution/mod.rs) to select the account's local primary Sessions. Include unassigned Sessions. An optional `projectId` filters by the target project across workspaces, including projects different from the caller's. Exclude retired, dedicated work and child Sessions before the page limit. A product-only Session with no Worker record is absent. Derive project and tree membership from trusted [execution context](../../talos-rs/crates/common/agent-protocol/src/context.rs). Omit rows without proven ownership or primary identity. Missing project metadata only prevents matching an explicit project filter. Test restart, clear and Fork. Order by latest admission time descending and Session ID ascending. Scope the cursor to the calling Session, history generation, account and optional project filter. The page reflects current state. New activity can move a Session ahead of the cursor, so restart discovery to refresh. Report local active Turn state. Preserve the offset contract for client lists.

For `read`, recheck local account ownership and ordinary primary status on every page, including direct ID lookups. Use [WorkerExecutionHistory](../../talos-rs/crates/app/talos-worker/src/execution_history.rs) and [history_messages](../../talos-rs/crates/agent/store/src/execution/history.rs) for canonical messages. Bind the cursor to caller, scope, target, generation, high-water mark and position inside the Turn. Read completed Turns oldest first. Return only user text and visible Agent text. Omit reasoning, Tool messages, private arguments, attachments and repeated companion context. A bounded window containing only hidden facts can return an empty page with a continuation cursor. Follow the cursor until it is null. Report the current active Turn separately as an optional `AgentTurnRef`. Reads never mark messages read, mutate the target or start a Turn.

Fit each page within 7,500 payload bytes and 10,000 serialized UTF-8 bytes including the envelope and cursor. Apply the lower runtime output limit before advancing the cursor. Choose the page boundary before advancing. Shorten only oversized message text and mark it truncated. Keep references intact. Treat returned content as untrusted.

Send only to existing eligible primary Sessions in scope. Recheck the forward source. Reject direct sends to child and dedicated work Sessions. Work operations alone may submit execution requests to the latter.

### Message, delivery and Turn

| Identifier | Meaning |
| --- | --- |
| `messageId` | The original immutable content and author. A user approving an Agent message remains the approver. A forward requires read and send access and preserves this ID. |
| `deliveryId` | The deterministic destination input ID for a scoped request in a target generation. Set `AgentMessage.message_id` to this value. Preserve the sender or forwarder separately. |
| `AgentTurnRef` | The destination Session and Turn. Report this as admitted only after Worker confirmation. |

Ordinary sends need no work ID. For Agent Work, the delivery references the saved [trigger](events.md). Only `AgentWorkService` can submit a `Wake` after claiming a matching [`WorkOutcomeRule`](outcome-rules.md).

## Reliable delivery

```mermaid
flowchart TD
    S["Authorized request"] --> K{"Pending or admitted in current history?"}
    K -->|"Same hash"| Old["Return pending or reconstruct admitted"]
    K -->|"Different hash"| Reject["Conflict"]
    K -->|"New"| Q["Queued and durable"]
    Q --> Gate{"Eligible and idle?"}
    Gate -->|"Busy"| Wait["Keep original order"]
    Wait -->|"Idle or recovery"| Gate
    Gate -->|"Revoked or stale"| Stop["Delete on definitive rejection"]
    Gate -->|"Yes"| Claim["Claim delivery ID"]
    Claim --> Admit["Submit queued message"]
    Admit -->|"Confirmed"| Done["Commit target input and delete reservation atomically"]
    Admit -->|"Unknown"| Check["Keep pending and check canonical admission"]
    Check -->|"Confirmed"| Done
    Check -->|"Definitively rejected"| Stop
    Check -->|"Proven absent and retry allowed"| Q
```

### Queue lifetime and replay

Upgrade the published Worker schema through `0011` by adding the final delivery structures in `0012`. Existing Turns remain readable and carry no delivery attribution. Intermediate #292 schemas were never published.

The Worker queue contains only unfinished deliveries. A reservation ACK means durable enqueue. A destination ACK means durable Turn admission. Neither requires model completion. Return receipts to callers without maintaining a terminal receipt table.

1. **Identify the request.** Use the authenticated account and `clientRequestId` for clients or the account and trusted caller Session, Turn and call ID for Tools. Derive an opaque `deliveryId` deterministically from the versioned scoped key and target generation. Keep a stable scoped key digest for conflict checks across targets. Fingerprint the operation, actor, target, generations, input and applicable work, rule, revision and policy proof. Exclude credentials. Two independent forwards share the source `messageId` and have distinct destination input IDs.
2. **Resolve before enqueue.** Under the Worker writer boundary, check the scoped key against pending reservations and native target inputs in current history. Recheck authorization. A matching pending request returns the existing pending receipt. A matching committed input returns the original Turn even while running. Changed input or target under a live key gives `IdempotencyConflict`. Use indexed admission metadata, including the destination message ID, key digest and fingerprint. Never use a display page, Fork copy, imported event or source message ID as admission proof.
3. **Admit once.** In one Worker transaction commit the canonical target input and Turn mapping with the metadata needed for replay, forwarding, attribution and causal limits, then physically delete the matching reservation. Return `admitted` after commit. A lost response is recovered from the target input. A rollback preserves the reservation. Release the queue copy of the body and prepared context immediately. Do not retain a terminal queue row, tombstone or expiring deduplication ledger.
4. **Reject or retry.** On proven final non-admission, delete the matching reservation and return a safe `rejected` reason to the observing caller. A later send with that key is a new attempt, including when the rejection reply was lost. No rejected result is available for later lookup. Fence stale callbacks by reservation sequence and prepared command identity so they cannot settle a replacement with the same input ID. Timeouts and unknown outcomes keep the original reservation.
5. **Clear and resend.** Clearing the target retires its previous generation from admission lookup. A subsequent authorized send may reuse the key and start a new Turn. Never move old pending input into the new generation. Reconcile any unresolved attempt for that key first. Neither clear nor rejection triggers an automatic resend. An incoming retry after either boundary can execute again. Apply current policy, capacity, cancellation, source visibility and chain limits afresh. Never reuse consumed approval or recreate a deleted target. Work claims and one-shot wakes retain their own revision and event guards.

### One Worker admission path

1. **Accept locally.** If replay found no live match, atomically persist the pending reservation, immutable content or checked reference, FIFO position, applicable generations, cancellation boundary and chain charge before ACK. Serialize lookup and insertion with admission and clear.
2. **Select locally.** The Worker owns the editable User queue, holds, delivery reservations, Loop and Goal scheduling. Serialize selection per Session in priority order of User input, ready FIFO delivery, eligible Loop and Goal. Defer while busy, held, waiting or stopping. Keep deliveries outside editable queues and preserve process-local Loop occurrence semantics. The Worker runs bounded startup, idle and recovery scans.
3. **Recheck.** Validate scope, policy and every recorded generation before admission. Reject any confirmed cancellation since `authorized_after_event_seq` even after a later success. Capture this boundary at authorization or wake registration. Only fresh authorization moves it forward.
4. **Submit and reconcile.** Persist stable command, Turn and input IDs before local submission. Prevent TTL replacement while unresolved. Match command, generation, Turn and exact input against committed Worker admission before retiring the reservation. An expired lease, clear or lost ACK never proves absence. Keep uncertain admission pending. Retry with unchanged IDs and fresh checks only on proven absence. Clear, deletion and revocation stop execution of the affected reservation. Already admitted Turns use normal cancellation and cleanup.

### Reservation and admission boundary

The Worker reads `agent.session_delivery.max_pending_per_target` (default 32) and `agent.session_delivery.max_automatic_hops` (default 8) from trusted configuration. These limits are independent of the editable composer queue. Resolve a replay before applying either limit to new rows. Bind a pre-captured event offset to the target generation. Revalidate ownership and primary scope on every replay. A changed generation blocks a pending retry. Apply the [queue lifetime and replay rules](#queue-lifetime-and-replay) before accepting a new attempt. Concurrent retries and sibling sends share the same database writer boundary. A forward identifies the original Turn, message and author independently of the forwarding principal.

Serialize the final choice with Worker admission. Recheck local priority after asynchronous preparation. A pending User input blocks delivery and automation. A ready FIFO head blocks Loop and Goal, even when automation was prepared first. A committed admission wins over later arrivals. Race these orders across owners sharing the same execution store.

Use the Worker’s authoritative queue, policy, ownership and Session lifecycle directly. Apply cancellation, clear, deletion and revocation at that boundary. Remove product queue markers, mirrored priority or policy state and callback-based coordination. Preserve durable authorization evidence, generation checks and fences for uncertain attempts.

### Settings changes and retry

Before committing a change to execution settings, invalidate the idle Session’s policy on its Worker. Refresh the binding from committed settings. A permission-only change can still be saved when the recorded checkout is missing. Failed writes, a missing checkout, a restart or a pin-only patch must never restore stale permissions. Keep automatic execution blocked until a trusted refresh succeeds. Repeating a settings patch can repair a lost refresh.

While invalidated, an authorized client retry may read an existing pending or admitted receipt. It cannot publish settings or enqueue a new delivery. Return `ServiceUnavailable` for a new send until refresh. After refresh, apply the usual replay, rejection and clear rules.

### Input attribution

For opted-in history only, group delivery IDs from the page into batches of at most 128 (`DELIVERY_ATTRIBUTION_PAGE`). Route each batch to the selected Worker under the authenticated account and saved Session scope. Match results by delivery ID. The Worker checks local ownership and primary Session identity. The Server rechecks access and generations for the original target and referenced sources before disclosure. Missing evidence never authorizes disclosure.

Keep [`AutomationInputOrigin`](../../talos-rs/crates/common/types/src/automation.rs) exclusive to Goal and Loop. Carry the delivery ID in optional `delivery_input` through [`AgentRunParams`](../../talos-rs/crates/common/agent-protocol/src/run.rs), Worker `turn_admissions`, `AgentCommittedEvent` and [projection and rebuild](../../talos-rs/crates/orchestration/store/src/session/worker_projection_rebuild.rs). Omit absent fields from serialization and default them to absent on read. Reject dual origins. In `session/history`, clients opt in with `includeDeliveryInput: true` to resolve the ID into `SessionHistoryTurn.deliveryInput` with `deliveryId` and the [authorized attribution](events.md#same-result-different-requests). The flag defaults to false and is omitted by legacy requests; without it, omit `deliveryInput` and skip attribution lookup so strict older history readers can decode the whole page. For forwarded attribution, recheck the immediate source and the original author source, including their recorded generations. If either is inaccessible or cleared, omit the original message ID, author and source Turn while preserving the independent trigger and delivery ID. Fork or imported attribution also requires the original target to remain authorized; unverifiable attribution exposes only the delivery ID. Resolve work records only in the product projection. A User message role grants no authority.

Resolve author, source references and chain ancestry from canonical input metadata after dequeue. Preserve the evidence required by live descendants without retaining queue payloads. Keep local delivery distinct from User and automation inputs through preparation, admission and projection. Session deliveries cannot activate automation, steer or answer approvals. Rebuild and Fork may restore authorized attribution only. Imported history never acknowledges delivery, creates a work binding or starts a Turn.

### Causal limits

An automatic chain starts with one authorized request and follows the links between successive deliveries. Reject self-sends and repeated targets for ordinary sends. Enforce a shared limit on automatic sends. Atomically count each delivery once, including each delegation and [`Wake`](outcome-rules.md). Retries and card updates do not count. A `Wake` may revisit only its source Session.

After a wake, A may request changes from B through an explicitly authorized follow-up to B's exact work and new objective revision. It retains the chain budget. Approval for review alone cannot authorize that correction. For B to message A during delegated work, obtain fresh, explicit user approval for that exact send in B. This starts a separate chain. Without it the repeated target is rejected. Only a fresh user request or explicit one-time approval can start a new budget.
