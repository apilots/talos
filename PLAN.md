# Refactor 050 · Worker, Session and Gateway reuse

[Design](spec/refactor-050-codebase-simplification/design.md#workflow-reuse) ·
[Scope, accounting and acceptance](spec/refactor-050-codebase-simplification/execution-plan.md#workflow-acceptance)

Remove repeated execution paths, protocol objects and scenario setup while
preserving product behavior, ownership boundaries and independent assertions.
Keep the existing 62 workspace members and use their current dependencies.

| Workflow | Consolidate | Preserve |
| --- | --- | --- |
| Worker execution | Run and compaction admission, local and RPC execution, shared lifecycle scenarios | Paused admission, resource ownership, cancellation, input, replay and terminal settlement |
| Session recovery | Typed event records, history projection, prompt content and recovery scenarios | Independent Worker and product cursors, notices, bounded snapshots, reset, rebuild and compaction coverage |
| Gateway contracts | Manifest-derived SDK methods, scoped REST inputs and common HTTP/App Server behavior | Personal Agents, actor and Computer scope, credentials, streaming and file transfer semantics |

Compare the batch to `917a5932c` and the cumulative change to `dfecef7a4`.
Report production and test raw lines and SLOC separately, including shared
implementation costs. Keep PR #271 in Draft until the original targets are met.
Run focused cases during development, then the complete local validation suite.
Real-service E2E remains a release check.

The three workflows remove 1,609 production and 1,198 test lines after shared
costs. The [cumulative results](spec/refactor-050-codebase-simplification/execution-plan.md#cumulative-change-from-dfecef7a4)
leave 42,549 test lines to the 50,000-line minimum and 53,625 to 30%.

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
