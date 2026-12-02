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
