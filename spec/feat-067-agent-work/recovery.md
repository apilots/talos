# 4 · Persistence, recovery and acceptance

[Agent Work](design.md) · [Session delivery](communication.md) · [Events](events.md) · [Continuation](continuation.md)

## Local ownership and atomicity

| Durable record | Owner and uniqueness | Recovery rule |
| --- | --- | --- |
| Session delivery and queue reservation | #292, scoped request key and unique target message ID | Recover the same queue position and admitted Turn mapping. |
| `agent_work` | #295, owning Worker, unique execution Session and creation key | Persist objective, revision, scope, stable Agent and Session references, evidence and source. Reuse allocated IDs. |
| `work_events` | #295, unique work, objective revision, source fact key and event kind | Assign a per-work sequence. Project cards from the latest current state. Retain lifecycle evidence and cause references independently of any subsequent execution. |
| `work_continuations` | #295, unique continuation ID and wait revision | Store condition, expected outcomes, authority, action, dispatch key and receipt. Claim once. Only a wake needs a continuation trigger. |
| Worker admission, approvals and terminal facts | Existing Harness and execution store | Reconcile from stable identity and committed receipts. Work state cannot override execution truth. |
| Timeline and card delivery | Existing product writer, unique destination generation, event ID and effect kind | Retry only the missing projection. Collapse identical main and source destinations. |

```mermaid
flowchart TD
    J["Worker commits execution fact"] --> R["Recover pending settlements"]
    R --> F["Resolve work and verify evidence"]
    F --> TX["Local transaction"]
    TX --> State["Apply evidence and work event once"]
    State --> Intent["Claim matching wait and persist effect"]
    Intent --> Commit["Commit local state and intent"]
    Commit --> Ack["Allow settlement acknowledgement"]
    Commit --> Send["Deliver outside the source lock"]
    Send --> Q["Queue receipt or Timeline receipt"]
    Q --> Done["Record effect acknowledgement"]
    Restart["Restart or missing receipt"] --> Scan["Scan pending intents"]
    Scan --> Send
```

1. **Delegate.** In the owning store reserve stable work and execution Session IDs, persist the verified binding intent, register any waits and record a durable dispatch intent before allowing B to run. A retry finds the same IDs and request hash. If creating a Session requires another store, reconcile that binding before sending. Show pending creation accurately. Only the destination queue can acknowledge durable enqueue.
2. **Observe.** In [`recover_worker_settlements`](../../talos-rs/crates/orchestration/service/src/turn/service/completion.rs), handle each relevant work fact on live and recovery paths before marking its settlement applied. The existing `dispatch_finished_turn` only runs for an eligible latest terminal event. Older recoverable facts need processing too. Ignore unrelated Sessions and compaction. Do not apply stale execution evidence to a revised objective.
3. **Commit.** In one local transaction deduplicate the fact, update the work view, append its attributed event, evaluate matching waits and persist each pending effect with a stable key. For executable requests, persist the verified [`WorkTriggerSource`](events.md) with the pending dispatch. Bind retries to that same source and operation key. Never reconstruct a wake from result text or the last sender. A commit failure keeps the original fact recoverable. Reprocessing the same committed fact retrieves the same intent. If stores differ, persist the receiving intent before acknowledging upstream. No cross-database transaction or synchronous cross-Session lock is required.
4. **Deliver.** Release the source lock before contacting the target. Use the existing durable queue for a wake, and the authorized product projection path for a notice. [Current settlement notices](../../talos-rs/crates/orchestration/store/src/session/agent_execution/notice.rs) validate same-Session identity. Add a checked destination projection for cross-Session reports. Never fabricate an Agent event in the destination, copy B's Turn identity into A, or require a live Turn for a card.
5. **Recover.** On startup and idle transitions reconcile unfinished bindings, pending effects and uncertain claims. A bounded retry scan covers lost local notifications. Back off on temporary errors. Stop on revoked authority, wrong generation or cancellation. Keep “work finished, report pending” visible. This provides idempotent logical admission and reporting, with no exactly-once claim for external side effects.

## Verification contract

Use a deterministic Harness, temporary SQLite stores and counters for Tool side effects, Provider calls, admissions and visible notices. Reopen the stores and reconstruct services at each fault boundary. These are proposed acceptance tests, not recorded test results.

| ID | Scenario | Required evidence |
| --- | --- | --- |
| S1 · #292 | List and page history including an oversized item, clear the target and replay the cursor | Only authorized canonical content, ≤10K tokens per item, stale cursor refused, zero target calls or mutation. |
| S2 · #292 | Forge sender, target scope, generation or grant. Change the approved payload. Attempt a cycle and an over-budget send | An authorized forward preserves the original message ID and sender across restart. A model-supplied continuation ID cannot use the reserved return path. No unauthorized read or queue row. Only verified user intent or exact approval allows a send. |
| S3 · #292 | Race 100 identical sends while busy, then change one payload under that key | One receipt, one logical admission, conflict for different content. No user steering or automation activation. |
| S4 · #292 | Crash before commit, after enqueue before ACK and after admission before ACK. Expire command TTL and race dispatchers | No false acceptance, no loss after ACK, same Turn on confirmed admission, unresolved claims never blindly replayed. |
| S5 · #292 | Queue behind active and waiting Turns. Cancel, revoke access, clear history or delete the target before admission | Respect user ordering, approval and cancellation. No implicit recreation, rerouting or late execution. |
| W1 · #295 | Agent A delegates to B and ends A1. Crash during Session registration and restart after B completes | One work binding, one isolated execution Session, same original A Session for A2 and no live parent requirement. |
| W2 · #295 | Replay all five trigger sources after restart. Compare B explicitly sending to A with B completing silently under A’s registered wait | A permitted send retains `Agent(B)` and message ID without consuming a wait. A claimed wake retains `Continuation(id)` and admits one A Turn without a B send. Reject missing, unknown or forged triggers. A receipt or lifecycle fact alone starts no Turn. |
| W3 · #295 | Replay a result with each of Record, Notify, AskUser and Wake | Respectively zero, zero, zero and one automatic A Turns. At most one notice per intended destination. AskUser needs a later explicit choice. |
| W4 · #295 | B finishes before registration is observed, A is busy, and several final results race for All | One aggregate Turn with every outcome, including failure and cancellation. Blockers never count as success. |
| W5 · #295 | Crash after work commit before settlement ACK, after queue admission or after Timeline write before receipt | Exactly one logical effect per key, no duplicate B execution or repeated A decision. Older pending facts survive a newer Turn. |
| W6 · #295 | Change the goal, revoke permission, cancel A, or clear its history before wake | Suppress stale actions. Do not expand tool authority, resume an unrelated approval or silently redirect the result. |
| W7 · #295 | Two works share an Agent. One needs approval while the other proceeds. Try forged work purpose, wrong parent and sibling approval | Fixed conversation and subtree checks hold. Only the exact live action resumes. Agent and Worker quotas still apply. |
| W8 · #295 | Repeat runner-unavailable observations, observe recovery, change the release commit, then ask a mixed-intent question | One meaningful notice per change, no model polling, no stale evidence, no new work for a passive read or ambiguous follow-up. |
| W9 · #295 | Disconnect central routing during same-Worker work. Try a remote execution target and a Swarm private send | Local deterministic flow succeeds without central requests. Unsupported cross-Worker work and unauthorized member messaging are rejected. |

The first integration demonstration should run S3, S4, W1, W2, W3 and W5 together. Swarm integration subsequently verifies reuse of these guarantees under its stricter board policy in [#279](https://github.com/apilots/talos/issues/279).
