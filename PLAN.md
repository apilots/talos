# PR #271 · Architecture upgrade and codebase simplification

**Draft** · [PR #271](https://github.com/apilots/talos/pull/271) · `refactor/049-phase1-pb`

Give each business decision one owner. Keep the execution path, supported
clients and user-visible behavior intact. Remove duplicate implementations
and then remove tests that observe exactly the same behavior.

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

## Implementation order

| Step | Work | Evidence needed to close |
| --- | --- | --- |
| 1 | [Check dependencies and contracts](spec/refactor-051-architecture-upgrade/design.md#a1-dependency-and-contract-boundaries) | Isolated SDK and Service dependency graphs, manifest coverage and a list of redundant API exports with their consumers. |
| 2 | [Separate Worker execution from transport](spec/refactor-051-architecture-upgrade/design.md#a2-worker-entry) | Library, direct gRPC and reverse Connect use the same admission guard and journal. |
| 3 | [Unify product settlement](spec/refactor-051-architecture-upgrade/design.md#a3-admission-and-settlement) | Live, interrupted and recovered invocations converge on the same durable receipt. |
| 4 | [Resolve execution context at the Worker](spec/refactor-051-architecture-upgrade/design.md#a4-execution-context) | Compare Worker calls and effective model, workspace and permissions for the same Turn. |
| 5 | [Bound historical reads](spec/refactor-051-architecture-upgrade/design.md#a5-history-and-projection) | Show identical snapshots and cursors with fewer rows decoded during history reads and subagent waits. |
| 6 | [Separate submission from observation](spec/refactor-051-architecture-upgrade/design.md#a6-client-recovery) | Reconnect after ACK without another Start. Preserve Desktop termination delivery after restart. |
| 7 | [Consolidate and verify](spec/refactor-051-architecture-upgrade/design.md#acceptance-and-delivery) | Map removed assertions to surviving observations, update net counts and run final local gates. |

The six stages and final verification are open. Start client recovery
alongside the Worker changes once the contract checks are in place. Keep the existing
[Session storage and fork guarantees](spec/refactor-048-incremental-session-history/design.md)
throughout. Storage conversion belongs to 048.

## Review gate

| Tracked source | Integrated main | Reviewed branch | Net lines removed |
| --- | ---: | ---: | ---: |
| Production | 277,435 | 261,385 | 16,050 |
| Tests, fixtures and E2E | 204,332 | 195,223 | 9,109 |
| Total | 481,767 | 456,608 | 25,159 |

The test target remains **50,000–70,000 lines and 30%–35%**. The shortfalls
are **40,891** and **52,191** lines at the respective lower bounds. Architecture
changes earn only measured savings. Keep #271 Draft until both targets and the
architecture checks pass. Reserve real-service E2E for release.
