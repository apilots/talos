# 1 · Authorized Session communication

[Agent Work](design.md) · [Owner #292](https://github.com/apilots/talos/issues/292) · [Work event provenance](events.md) · [Acceptance](recovery.md)

## One boundary for reads and sends

```mermaid
flowchart TD
    L["Kernel model"] --> T["session · list, read, send"]
    T --> B["ToolContext · AgentCaller and call ID"]
    B --> Adapter["talos-base"] --> API["TalosService"]
    R["Gateway · Actor"] --> API
    API --> P["ResourceAccessService and operation checks"]
    W["AgentWorkService · authorized Wake"] --> P
    P -->|"Deny"| X["No disclosure or effect"]
    P -->|"List or read"| H["Authorized Session list or history"]
    P -->|"Send"| I{"Verified send intent?"}
    I -->|"No, live caller"| A["Request approval in source Turn"]
    I -->|"No approval path"| X
    A -->|"Typed action resolved"| Resume["Resume same Tool call"]
    Resume -->|"Approved and revalidated"| Q["Commit the delivery reservation"]
    I -->|"Yes"| Q
    Q --> ACK["Return durable receipt"]
    Q --> D["Dispatch through normal Turn admission"]
```

Expose these operations through `TalosService`. Reuse the existing caller identities.

- **Client request.** The Gateway supplies [`Actor`](../../talos-rs/crates/infra/auth/src/actor.rs). Reuse the access checks and queries behind [`list_sessions`, `get_session_history` and `get_active_turn`](../../talos-rs/crates/orchestration/service/src/service/facade.rs) for the corresponding reads, applying the additional communication scope before returning results.
- **Kernel Tool.** Follow [`AutomationTool`](../../talos-rs/crates/action/tools/src/tools/automation.rs). Read [`AgentCaller`](../../talos-rs/crates/common/types/src/subagent.rs) and the call ID from `ToolContext`. The embedded Worker receives [invocation resources](../../talos-rs/crates/app/talos-worker/src/resource_tools.rs) from `talos-base`. Implement the new operations using the [`AutomationControl`](../../talos-rs/crates/action/tools/src/automation_control.rs) pattern. The [`talos-base` adapter](../../talos-rs/crates/app/talos-base/src/application_automation_control.rs) forwards the call to `TalosService`. Extract the shared live-caller checks from [`SubagentService::authorize_caller`](../../talos-rs/crates/orchestration/service/src/subagent/control.rs). Keep child ownership checks local to subagents. The model cannot set the caller, permissions or routing.
- **Automatic wake.** `AgentWorkService` supplies the saved approval, immutable outcome rule ID and objective revision. Check the source Session and current permissions again before delivery. Never reuse a user's access token as a background credential.

### Session operations

Keep the existing client list and history contracts unchanged. Add `session/send` to the client API with `clientRequestId` and the send arguments below. A direct text send has no source Session. Derive a forward’s content source from `turn.sessionId` and a Tool’s calling Session from `AgentCaller`. Return the same receipt. Clients continue using `session/list` and `session/history`. The proposed `session` Tool uses a tagged `action` with these variants. The table uses [wire field names](../../docs/development/API.md). An optional field ends in `?`. The adapter supplies trusted context and the retry key separately.

| Action | Arguments | Result |
| --- | --- | --- |
| `list` | `projectId?`, `cursor?`, `limit?` | `data` of authorized {`sessionId`, `hasActiveTurn`}, `nextCursor` |
| `read` | `sessionId`, `cursor?`, `limit?` | `data` of {`turn`, `messageId`, `role`, `text`, `truncated`}, `nextCursor`, `activeTurn` |
| `send` | `sessionId`, one tagged input of text or a reference to {`turn`, `messageId`} | Receipt with `deliveryId`, `messageId` and a tagged status |

Use `AgentTurnRef` for `turn`. Project only the permitted role and text from [`AgentMessage`](../../talos-rs/crates/common/agent-api/src/message.rs) and the active state from [`SessionActiveTurnStatus`](../../talos-rs/crates/common/agent-api/src/event.rs). A forward resolves its reference under read authorization. No raw history or private Tool arguments cross this boundary.

A receipt is `pending` until admission is known, `admitted` with an `AgentTurnRef`, or `rejected` with a safe reason after definitive non-admission. Replaying the same authorized send returns the current receipt. Before acceptance use existing [`ErrorCode`](../../talos-rs/crates/infra/error/src/lib.rs) values such as `InvalidRequest`, `PermissionDenied` and `IdempotencyConflict`. Sending never creates work or registers a rule.

Reuse [`SessionQuery.after` and `SessionPageCursor`](../../talos-rs/crates/orchestration/store/src/session/types.rs) for discovery. Apply scope and visibility filters before the limit. The existing [`SessionListRequest`](../../talos-rs/crates/common/types/src/session.rs) uses offsets. Do not convert an offset to a cursor.

- **Scope.** [ResourceAccessService](../../talos-rs/crates/orchestration/service/src/access/service.rs) checks ownership. Also check operation, Computer, Workspace and Session scope for the same user and Worker. Default discovery to the authorized project. Exact IDs grant nothing. Child history requires root access. Reject direct sends to subagent Sessions. Resolve the binding internally for authorized reads. Reject ordinary sends to dedicated execution Sessions. Only work operations may target them for execution.
- **Read.** Page messages within each [`SessionHistoryTurn`](../../talos-rs/crates/common/agent-api/src/history.rs). Wrap the [terminal Turn cursor](../../talos-rs/crates/orchestration/service/src/history/service.rs) with the current terminal sequence and next message index. Bind this opaque cursor to caller, scope, Session, generation and high-water mark. Recheck each page. For Tools, reuse [`MAX_MODEL_TOOL_BYTES` and UTF-8 truncation](../../talos-rs/crates/action/tools/src/output_budget.rs). Follow `AutomationTool` and budget at most 7,500 bytes for the payload. Fit the entire serialized response including envelope and cursor within 10,000 bytes. Choose page boundaries before advancing the cursor. If a single item is too large, shorten only its text, set `truncated` and preserve the reference for authorized inspection. Never shrink identifiers or drop rows after calculating `nextCursor`. Return active status separately. Reads never mark messages read, start a Turn or change the target. Treat content as untrusted.
- **Send.** An authenticated client authorizes its exact request subject to access and operation checks. For Tool sends, delegations and revisions require [one-time approval](outcome-rules.md#two-different-kinds-of-waiting) of the final target, content, evidence and proposed actions. A mention or an earlier wake does not authorize a generated brief. Targets enforce their own tool and disclosure permissions.

The control port returns `Executed` or `PendingApproval`. Map the latter to [`ToolDispatchOutcome::Pending`](../../talos-rs/crates/action/tools/src/output.rs). Extend [`UserActionParams` and `UserActionResponse`](../../talos-rs/crates/common/types/src/user_action.rs) with an allow-once or deny decision. Before suspension store the operation fingerprint bound to Session generation, Turn, call and target. The Worker commits `WaitingForInput` with the action ID and releases the invocation. On same-call resume verify the committed action, fingerprint and response, reconciling any projection lag first. Consume approval atomically with the write. Changed content needs new approval. Denial or missing proof causes no dispatch.

### Message, delivery and Turn

| Identifier | Meaning |
| --- | --- |
| `messageId` | The original immutable content and author. A user approving an Agent message remains the approver. A forward requires read and send access and preserves this ID. |
| `deliveryId` | One send to one Session. Record the sender or forwarder. Reuse this ID as the destination input's `AgentMessage.message_id`. Retries keep the same ID. |
| `AgentTurnRef` | The destination Session and Turn. Report this as admitted only after Worker confirmation. |

Ordinary sends need no work ID. For Agent Work, the delivery references the saved [trigger](events.md). Only `AgentWorkService` can submit a `Wake` after claiming a matching [`WorkOutcomeRule`](outcome-rules.md).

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
    Gate -->|"Yes"| Claim["Claim delivery ID"]
    Claim --> Admit["Submit queued message"]
    Admit -->|"Confirmed"| Done["Admitted with Turn ID"]
    Admit -->|"Unknown"| Check["Reconcile command and Worker receipt"]
    Check -->|"Confirmed"| Done
    Check -->|"Proven absent and retry allowed"| Q
```

### One admission path across processes

The [`SessionMessageQueueService`](../../talos-rs/crates/orchestration/service/src/message_queue/service.rs) queue for User and Loop entries stays process-local. The accepted delivery row in `talos-store` is the durable reservation. Never copy it into a second inbox or expose it to queue edit, reorder, manual start or steer.

1. **Accept.** Key client sends by authenticated user and `clientRequestId`. Record the target history generation and, when present, the calling and forwarded-from Session generations. Bind all applicable generations to the fingerprint. Later non-Session adapters must bind a verified job occurrence or integration event ID. Reuse the Tool invocation key on replay. Hash the authenticated user ID, operation, target and generation, payload, approved scope and any work ID, objective revision and outcome rule ID. Include the trusted `AgentCaller` and call ID for Tool requests. Exclude credentials. Recheck access on replay. Changed input conflicts. Atomically enforce the per-target delivery limit and save content or reference, receipt and FIFO position before ACK.
2. **Select.** Under existing [Session ownership](../feat-057-session-ownership/design.md), select in strict order of local User, ready delivery (FIFO), eligible Loop, then Goal. Select User and Loop separately from the existing mixed queue. Guard `submit_turn_owned` against automatic admission ahead of an eligible delivery. Preserve FIFO within each class. Preserve Loop occurrence semantics. Defer while held, busy, waiting or shutting down. Run bounded delivery scans in `TurnService` at startup, on idle and in the background. Reuse [scan scope checks](../../talos-rs/crates/orchestration/service/src/automation/goal_loop/facade.rs) independently of Goal or Loop installation. Honor `SessionScanScope`. A pending delivery waits for a process allowed to scan that Session.
3. **Authorize.** Before admission recheck access, approval and every recorded history generation. Capture the target’s committed sequence at authorization as `authorized_after_event_seq` (at registration for a wake). Reject if any later terminal event in that generation confirms cancellation, even if another Turn subsequently succeeds. The [latest-event automation check](../../talos-rs/crates/orchestration/service/src/automation/goal_loop/explicit_dispatch.rs) alone cannot detect this. Only a new explicit authorization may advance that boundary.
4. **Submit.** Use [prepared submission](../../talos-rs/crates/orchestration/service/src/turn/service.rs) with `queued:{delivery_id}` and stable request, Turn and input IDs persisted before the Worker call. Keep unresolved delivery commands non-expiring (`record_expires_at: None`) so [TTL replacement](../../talos-rs/crates/orchestration/store/src/session/agent_execution/idempotency.rs) cannot mint new IDs. Keep ordinary command TTLs unchanged.
5. **Reconcile.** Match [`AgentCommandIdentity`](../../talos-rs/crates/common/agent-protocol/src/run.rs), target history generation, `AgentTurnRef` and exact input ID in [admission projection](../../talos-rs/crates/orchestration/store/src/session/worker_projection_metadata.rs). Commit the admitted mapping and retire the reservation together. Lost ACK, expired lease or missing command after clear never proves absence. Keep the delivery reserved while admission is uncertain. Retry with identical IDs and fresh checks only after proving no admission occurred. Clear, deletion and revocation prevent new execution. Already admitted Turns use normal cancellation and cleanup.

### Input attribution

Keep [`AutomationInputOrigin`](../../talos-rs/crates/common/types/src/automation.rs) exclusive to Goal and Loop. Carry the delivery ID in optional `delivery_input` through [`AgentRunParams`](../../talos-rs/crates/common/agent-protocol/src/run.rs), Worker `turn_admissions`, `AgentCommittedEvent` and [projection and rebuild](../../talos-rs/crates/orchestration/store/src/session/worker_projection_rebuild.rs). Omit absent fields from serialization and default them to absent on read. Reject dual origins. In `session/history`, resolve the ID into `SessionHistoryTurn.deliveryInput` with `deliveryId` and the [authorized attribution](events.md#same-result-different-requests). Redact inaccessible details. The Worker never resolves work records. A User message role grants no authority.

Branch before both the [non-Loop fallback](../../talos-rs/crates/orchestration/service/src/turn/service/message_queue.rs) and user input normalization in `TurnService`. Session deliveries cannot activate automation, steer or answer approvals. Rebuild and Fork may restore authorized attribution only. Imported history never acknowledges delivery, creates a work binding or starts a Turn.

### Causal limits

An automatic chain starts with one authorized request and follows the links between successive deliveries. Reject self-sends and repeated targets for ordinary sends. Enforce a shared limit on automatic sends. Atomically count each delivery once, including each delegation and [`Wake`](outcome-rules.md). Retries and card updates do not count. A `Wake` may revisit only its source Session.

After a wake, A may request changes from B through an explicitly authorized follow-up to B's exact work and new objective revision. It retains the chain budget. Approval for review alone cannot authorize that correction. For B to message A during delegated work, obtain fresh, explicit user approval for that exact send in B. This starts a separate chain. Without it the repeated target is rejected. Only a fresh user request or explicit one-time approval can start a new budget.
