# Refactor 050 · Business coverage and codebase simplification

[Coverage ownership across 18 journeys](spec/refactor-050-codebase-simplification/design.md#workflow-reuse) ·
[Source ranges and estimates](spec/refactor-050-codebase-simplification/execution-plan.md#net-reduction-estimate) ·
[Measured results](spec/refactor-050-codebase-simplification/execution-plan.md#worker-protocol-cutover)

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
3. Integrate main `92e4895f3`. Generate the Session subagent query from the
   Gateway manifest. Preserve read-only access, model selection and browser feedback.
4. Ship Server and Worker together. All 52 unary Worker environment operations
   use the same PB envelope. Worktree progress streams on the same service.
   Only advertised capabilities are available. No legacy route remains.

## Target and evidence

| Source | Integrated main | Branch | Net raw reduction |
| --- | ---: | ---: | ---: |
| Production | 277,435 | 261,385 | 16,050 |
| Tests and fixtures | 204,332 | 195,223 | 9,109 |
| Total | 481,767 | 456,608 | 25,159 |

Keep both test targets **50,000–70,000 lines and 30%–35%**. The respective
shortfalls are **40,891** and **52,191** lines against the integrated main.
The [ledger](spec/refactor-050-codebase-simplification/execution-plan.md#worker-protocol-cutover)
also records the original frozen baseline and the cost of retaining new coverage.
Keep #271 Draft and reserve real-service E2E for release.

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
