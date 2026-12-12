# Refactor 050 · Business coverage and codebase simplification

[Coverage ownership across 18 journeys](spec/refactor-050-codebase-simplification/design.md#workflow-reuse) ·
[Source ranges and estimates](spec/refactor-050-codebase-simplification/execution-plan.md#net-reduction-estimate) ·
[Measured results](spec/refactor-050-codebase-simplification/execution-plan.md#cumulative-change-from-dfecef7a4)

**Draft** · `refactor/049-phase1-pb` · [PR #271](https://github.com/apilots/talos/pull/271)

Preserve all clients, behavior and the 62-crate architecture. Server uses the
Worker API in process or over RPC. Worker owns admission, execution and
settlement. Do not bypass the Harness or move execution into Server.

## Implementation checkpoint

1. Move shared PB bindings and prompt contracts into Common. Keep SDK transport
   in Gateway, channel orchestration in Server, and Skill and tool policy in Action.
   Reuse the existing descriptor lists for the Worker environment API.
2. Use the same SQLite projection and shared execution objects across compatible
   tests. Keep independent state, real transport, timing, failure and UI checks.
3. Compare against integrated main `dfecef7a4`. Run scoped cases while working,
   then the full local gates. Reserve real-service E2E for release.

## Target and evidence

| Source | Main raw | Previous `932995de9` | Current raw | Saved this batch | Saved since main |
| --- | ---: | ---: | ---: | ---: | ---: |
| Production | 276,423 | 262,226 | 261,349 | 877 | 15,074 |
| Tests and fixtures | 203,584 | 196,133 | 194,439 | 1,694 | 9,145 |
| Total | 480,007 | 458,359 | 455,788 | 2,571 | 24,219 |

Keep the original **50,000–70,000 lines and 30%–35%** test targets. The
shortfalls are **40,855** and **51,931** lines respectively. The previous
1,198-line batch is already included. See the [ledger](spec/refactor-050-codebase-simplification/execution-plan.md#implementation-ledger)
for classification effects and retained coverage. The 18 reviewed journeys do
not justify removing another layer. Keep #271 Draft.

# Worker Turn Storage and Session Fork

[Spec 048](spec/refactor-048-incremental-session-history/design.md) defines
the persistence, recovery and ownership boundaries.

1. **Persist Turn facts.** Write complete typed facts to the Session JSONL
   stream. Synchronize before publishing scalar SQLite indexes. Restore
   checkpoints from their committed event sequence. Check bounded reads,
   rollback, restart and generation reclamation.
2. **Convert released data.** Use one new migration through the Upgrade
   module. Verify the released waiting fixture, repeatable conversion and
   original cursor and settlement semantics.
3. **Fork a completed prefix.** Copy the selected prefix into an independent
   child Session and load its product projection through the existing Store.
   Verify concurrent retry, independence after parent retirement, child
   continuation and view rebuild. Keep the completed Turn entry in Desktop.
4. **Verify and review.** Compare matched long-Turn read and write workloads,
   including SQLite/WAL, JSONL, synchronization and retained bytes. Check
   unchanged Prompt bytes. Run focused integration tests and independent
   review, and maintain one English PR commit.
