# 4 · Persistence, recovery and acceptance

[Agent Work](design.md) · [Session delivery](communication.md) · [Events](events.md) · [Outcome rules](outcome-rules.md)

## Local ownership and atomicity

`talos-store` persists work and delivery records. They reference execution events committed by the Worker in `talos-agent-store`. Use [the existing store dependencies](../../talos-rs/crates/orchestration/store/Cargo.toml) for SQLite transactions and unique constraints through `sqlx`, and `uuid` for opaque IDs. Follow [Turn submission hashing](../../talos-rs/crates/orchestration/service/src/turn/mod.rs) with a typed `serde_json` fingerprint and `sha2`. Keep the delivery key distinct from the Turn command key. No separate event broker, execution log or card database is needed.

| Record or view | Responsible component | Recovery key and behavior |
| --- | --- | --- |
| `session_deliveries` | `TalosService` and `TurnService` | The scoped request key identifies one delivery. Its ID preserves the FIFO position and maps to the admitted `AgentTurnRef`. |
| `agent_work` | `AgentWorkService` | Reuse the work ID and execution Session for the same creation key. Save the objective, revision, approved scope, source Session, Agent, evidence and outcome rules. Save the applied rule ID and any delivery reference on the work, keyed by terminal event ID. |
| `work_events` | `AgentWorkService` | Deduplicate by work ID, objective revision and source event ID. Record creation once and first admission at most once per work. Allow at most one terminal outcome per revision. |
| Turn admission, pending input and outcome | Worker Harness and `WorkerExecutionStore` | Reconcile committed events for the exact Turn. A work status cannot override the Worker journal. |
| Work card | UI reading work and Session state | Display one card per work and authorized destination. Use the Agent identity for a fixed conversation without a Session row. Collapse identical destinations. Highlight each event once. Refresh from committed state on reconnect. |

```mermaid
flowchart TD
    J["Worker commits AgentEvent"] --> R["TurnService reconciles the event"]
    R --> F["AgentWorkService checks the objective revision and evidence"]
    F --> TX["talos-store transaction"]
    TX --> State["Record the work change once"]
    State --> Intent["Claim any matching outcome rule"]
    Intent --> Commit["Commit work and any Wake delivery together"]
    Commit --> Ack["TurnService can acknowledge settlement"]
    Commit -->|"After releasing B's lease"| Scan["Select pending deliveries"]
    Restart["Restart or idle"] --> Scan
    Scan --> Send["Recheck access and submit to A"]
    Send --> Result["Reconcile admission by delivery ID"]
```

1. **Delegate.** `AgentWorkService` reserves work and Session IDs and saves the objective, chosen action and pending delivery request before B runs. Reusing the key with a different brief, completion criteria, target or outcome action conflicts. Reconcile partial Session creation before sending.
2. **Observe.** Associate the proposed `AgentTurnRef` with the objective revision before dispatch. When [`talos-store` projects Worker events](../../talos-rs/crates/orchestration/store/src/session/worker_projection.rs), record `Started` on the first matching `TurnStarted`. Recover it from committed admission if the acknowledgement is lost. Skip compaction, imported history, unrelated Sessions and stale evidence.
3. **Settle.** `TurnService` processes each `WorkerSettlementRecord` in [`AgentSessionEventCursor`](../../talos-rs/crates/common/agent-protocol/src/execution_events.rs) order within the Session and history generation. [`recover_worker_settlements`](../../talos-rs/crates/orchestration/service/src/turn/service/completion.rs) must handle both `WaitingForInput` and `Finished` before acknowledgement. Run the work transaction before `dispatch_finished_turn` and before acknowledging settlement. On a transient failure skip dispatch and acknowledgement, log internally and retry. The current warning path can dispatch before checking `failed`. Keep unrelated settlement warnings unchanged.
4. **Commit.** In one `talos-store` transaction, `AgentWorkService` deduplicates the event, updates the work, claims matching outcome rules and reserves each wake through the same #292 Store operation, including its key, receipt and FIFO position. A temporarily full target leaves the rule unclaimed for a bounded retry against the recorded outcome. Never dispatch a Worker call inside the transaction. A Worker event is identified by Session ID, history generation and Worker offset. Save [`WorkTriggerSource`](events.md) once per execution request. A failed commit leaves the settlement pending. Replay returns the same request.
5. **Deliver.** In `spawn_turn_completion`, defer scheduling the asynchronous delivery scan until `drop(ownership)` releases B’s [execution Session lease](../../talos-rs/crates/common/run-control/src/session_owner.rs) and let the scan dispatch the committed wake to A’s source Session through [Session delivery](communication.md). For card updates, publish a change signal after commit. Recheck permissions on every read and evidence fetch. Refresh after a missed signal. Even an empty fixed conversation can display a card without appending a [`TimelineSystemNotice`](../../talos-rs/crates/orchestration/store/src/session/agent_execution/notice.rs) or fabricating an `AgentEvent`.
6. **Recover.** On startup and when a Session becomes idle, check incomplete Session creation, pending actions and unconfirmed admissions. Use bounded scans with backoff for missed signals. Stop stale or revoked actions. Show pending deliveries on the card. Retrying notification never reruns a Turn. External side effects have no exactly-once guarantee.

## Verification contract

Use a deterministic Harness, temporary SQLite stores and counters for Tool side effects, Provider calls, admissions and card notifications. Reopen the stores and reconstruct services at each fault boundary. These are proposed acceptance tests, not recorded test results.

| ID | Scenario | Required evidence |
| --- | --- | --- |
| S1 · #292 | Page a multi-page Turn with an oversized message, clear the target and replay the cursor | Only authorized canonical content, ≤10,000 serialized bytes per Tool result including escaped text and cursor, no skipped items or truncated IDs, stale cursor refused, zero target calls or mutation. |
| S2 · #292 | Forge sender, target scope, generation or approval. Change the approved payload. Attempt a cycle and an over-budget send | An authorized forward preserves the original message ID and sender across restart. A model-supplied rule ID cannot authorize a wake. No unauthorized read or delivery record. Only a direct user request or exact Tool approval allows a send. Approving B never authorizes a second delegation to C. Resume a pending Tool twice before UI catch-up and consume approval once. |
| S3 · #292 | Race 100 identical sends while busy, then change one payload under that key | One receipt, one logical admission, conflict for different content. No user steering or automation activation, including after Turn preparation. Two independently approved forwards of the same message have distinct delivery IDs and one author. |
| S4 · #292 | Crash before commit, after enqueue before ACK and after admission before ACK. Expire command TTL, race two processes sharing `TALOS_HOME` and rebuild history or Fork | No false acceptance, no loss after ACK, same Turn on confirmed admission, no retry while admission is uncertain, no replay from imported history or rebuild. |
| S5 · #292 | Queue behind active and waiting Turns. Cancel, revoke access, clear history or delete the target before admission | Respect user ordering, approval and cancellation. No implicit recreation, rerouting or late execution. Generic queue edit, steer and manual start cannot bypass handoff checks. Fresh authorization after a past cancellation works. A later cancellation wins. Pending delivery delays Goal without replaying a lost Loop. |
| W1 · #295 | Agent A delegates to B and ends A1. Crash during Session registration and restart after B completes | One work binding, one isolated execution Session, same original A Session for A2 and no live parent requirement. |
| W2 · #295 | Replay the three initial triggers after restart, then all five at integration. Compare B explicitly sending to A with B completing silently under A's registered outcome rule | A permitted send retains `Agent` with B’s identity and message ID without claiming the rule. A claimed wake retains `OutcomeRule` with the saved rule ID and admits one A Turn without a B send. Reject missing, unknown or forged triggers. Reject a repeated target without fresh user approval. A receipt or lifecycle fact alone starts no Turn. |
| W3 · #295 | Replay a result with each of Record, Notify, AskUser and Wake | Respectively zero, zero, zero and one automatic A Turns. At most one card notification per destination. AskUser needs a later explicit choice. Concurrent duplicate choices dispatch once. A missing answer, output limit or pending review yields no completion or automatic retry. Reject weaker completion criteria. A delivered proposal can wake its reviewer once. |
| W4 · #295 | B completes while A is busy or its queue is full. Replay settlement and free capacity. Attempt `All` | One delivery after capacity returns. No duplicate rule application. Reject unsupported aggregation before creating work. |
| W5 · #295 | Crash after work commit before settlement ACK, after delivery admission or after card commit before notification | One action per key, no duplicate B execution or repeated A decision. Older pending facts survive a newer Turn. Started is visible before settlement even without ACK. |
| W6 · #295 | Replace a wake with record before settlement, change the objective, revoke access or clear A before admission | A stale rule ID cannot replace the new rule. B keeps running after a rule edit. Reject edits after application and suppress unauthorized or obsolete deliveries. |
| W7 · #295 | Two works share an Agent. One needs approval while the other proceeds. Try forged work purpose, wrong parent and sibling approval | Fixed conversation and subtree checks hold. Only the exact live action resumes. A mention grants no project access. Recover a valid child using its saved work root. Reject a mismatched work binding on replay. Test concurrent work Turn limits separately from subagent limits. Untyped Message waits have no approval button. |
| W8 · #295 | Ask a mixed-intent question. At integration, repeat runner-unavailable observations, observe recovery and change the commit | One card notification per change, no model polling, no stale evidence, no new work for a passive read or ambiguous follow-up. |
| W9 · #295 | Run local delegation with Talos Server offline. Repeat on Talos Server with an embedded Worker. Try a standalone Worker, two Workers and a private Swarm send | Both embedded paths use the same `TalosService` checks. Local aliases resolve offline. Reject unsupported Worker targets and private member sends before dispatch. An ACP target needs no Talos Tools. An incomplete ACP wake cannot run. |
| W10 · #295 | Race confirmed cancellation and completion, then revise the objective and replay the old settlement | One terminal outcome per revision, one first admission per work, no stale evidence or duplicate return. One `ReviewRequested` decision per proposal. A stale decision cannot accept a `Revised` objective. An approved revision can revisit B once without resetting the hop budget. |
| W11 · #295 | Deliver to an empty fixed conversation, then revoke access and follow an old evidence link | List by Agent before a Session exists. Refresh existing Sessions via their subscriptions on every transport. One authorized card, no fabricated Turn or duplicate Timeline entry, no disclosure after revocation. Dedicated execution Sessions stay out of ordinary lists and automatic memory updates. |

The first integration demonstration should run S3, S4, W1, W2, W3 and W5 together. Swarm integration subsequently verifies reuse of these guarantees under its stricter board policy in [#279](https://github.com/apilots/talos/issues/279).
