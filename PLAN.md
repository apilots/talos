# PR #271 · Architecture upgrade and codebase simplification

**Ready for review** · [PR #271](https://github.com/apilots/talos/pull/271) · `refactor/049-phase1-pb`

**Current scope** · Deliver the architecture upgrade. Preserve the execution
path and business coverage. Work toward the 050 line targets is paused.

| Contract | What it decides |
| --- | --- |
| [051 · Architecture upgrade](spec/refactor-051-architecture-upgrade/design.md) | Where decisions belong, which dependencies to remove and how to verify the migration. |
| [050 · Simplification](spec/refactor-050-codebase-simplification/design.md) | Coverage ownership across 18 journeys, scope of safe deletion and [counting rules](spec/refactor-050-codebase-simplification/execution-plan.md#counting-rules). |

Both specs ship in this PR. Update this plan as each stage passes. Keep one
[measurement ledger](spec/refactor-050-codebase-simplification/execution-plan.md#worker-protocol-cutover).

## Starting point

The [reviewed implementation](https://github.com/apilots/talos/commit/8d2222ed89a1796f92d2482113123444ec3ceb20)
includes main `92e4895f3`. It already shares the Gateway manifest, 52 unary
Worker operations and generated subagent codecs. Worktree progress streams on
the same service. Keep this cutover and the 62-crate layout.

## Architecture delivery

| Stage | Implementation and review evidence |
| --- | --- |
| [A1 · Dependencies and contracts](spec/refactor-051-architecture-upgrade/design.md#a1-dependency-and-contract-boundaries) | Check isolated product graphs. Relay is opt-in. Desktop uses one shared reservation. The Gateway manifest supplies 125 response entries, including aliases and null results. |
| [A2 · Worker entry](spec/refactor-051-architecture-upgrade/design.md#a2-worker-entry) | Library and RPC share [WorkerExecution](talos-rs/crates/orchestration/agent/src/execution.rs). Verify admission, resource cleanup, lease revocation and backpressure across host entry points. |
| [A3 · Settlement](spec/refactor-051-architecture-upgrade/design.md#a3-admission-and-settlement) | Service consumes one permit. Interrupted, live and recovered invocations use the [same receipt consumer](talos-rs/crates/orchestration/service/src/turn/service/completion.rs). Verify continuation, accounting, queue, compaction and clear/delete behavior. |
| [A4 · Context](spec/refactor-051-architecture-upgrade/design.md#a4-execution-context) | Service forwards saved IDs and selection. The [Harness](talos-rs/crates/orchestration/agent/src/harness/context.rs) resolves effective inputs. Check fixed Personal Agent binding, child overrides, command replay and changed configuration. |
| [A5 · History](spec/refactor-051-architecture-upgrade/design.md#a5-history-and-projection) | [Turn reads](talos-rs/crates/orchestration/service/src/timeline/turn_events.rs) pin the tail and decode only that Turn. Verify concurrent appends, multi-page reads and subagent waits. |
| [A6 · Recovery](spec/refactor-051-architecture-upgrade/design.md#a6-client-recovery) | TUI resumes an acknowledged Turn without another Start. Desktop preserves renderer subscription IDs after backend replacement. Check replay, lag and unsubscribe. |

Keep [048 storage and fork guarantees](spec/refactor-048-incremental-session-history/design.md)
throughout. Run the [local gates](spec/refactor-050-codebase-simplification/execution-plan.md#validation)
and record the independent review in #271. Deploy Server and Worker together.

## Review after 051

The review fixes restore rejected child reservations, recover missed or
cleared Turns in the TUI and persist settlement warnings once per Worker
receipt. The [050 ledger](spec/refactor-050-codebase-simplification/execution-plan.md#review-after-051)
uses the same integrated main and counting rules.

| Tracked source | Integrated main | Review branch | Net lines removed |
| --- | ---: | ---: | ---: |
| Production | 277,435 | 261,650 | 15,785 |
| Tests, fixtures and E2E | 204,332 | 195,622 | 8,710 |
| Total | 481,767 | 457,272 | 24,495 |

The original test targets remain **50,000–70,000 lines and 30%–35%**.
The shortfalls are **41,290** and **52,590** lines at the lower bounds.
Review can proceed while both targets remain open. Reserve real-service E2E for release.
