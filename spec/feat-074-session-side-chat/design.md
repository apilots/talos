# Side chats in Session details

**Status** Active · [Registry](../REGISTRY.md)

## Decision

A Side is an owner-controlled child Session. Capture the parent's committed
conversation once, then run independent Turns. Preserve the existing UI. A
delegated Subagent can use the same capture operation when requested. Keep
authorization, reporting and lifecycle specific to each relationship.

| Creation | Parent relation | Initial history | Who drives subsequent Turns |
| --- | --- | --- | --- |
| Ordinary Fork | Provenance only, independent root | Existing selected terminal Turn, visible | Owner |
| Side | Direct child of an eligible Standard root | Latest safe committed prefix, hidden | Owner |
| Subagent | Direct child of the authenticated caller, possibly nested | Empty by default, optional hidden prefix | Authorized delegator |

**Example.** The main Turn has committed the user's question and a tool result
and is streaming a paragraph. A Side can see the tool name and outcome. Raw tool payloads stay private. It cannot see
the unfinished paragraph, future messages or approvals. When the parent
finishes, a status indicator can change. The model receives no extra input.
Reopening the Side keeps the same context. Open another Side for a newer cut.
Files in the shared working directory can still change independently.

### Reference implementation

Local OpenAI Codex checkout at `cfbdbdcc4a`, paths relative to `codex-rs/`:

- `tui/src/app_server_session.rs` (`fork_side_thread`, `thread_inject_items`)
  attaches a fork and installs policy and history boundary before user input.
  `context-fragments/src/side_conversation.rs` defines reference-only history.
- `tui/src/app/side.rs` separates inherited history from visible messages and
  observes parent status. The inspected path shows no per-Turn parent refresh.
- `app-server/src/request_processors/thread_processor.rs` and
  `core/src/thread_manager.rs` handle interrupted history in the copy.
  Talos uses a safe committed prefix and leaves the source running.
- `core/src/tools/handlers/multi_agents_v2/spawn.rs` accepts `fork_turns`
  (`all` or `none`, default all). Talos preserves its current isolated default.
  This comparison covers the local TUI and server, without assuming mobile internals.

## User experience

- Keep case-insensitive leading `/side`, suggestions, `/side question`, multiple
  drafts, right workspace tabs, overview and mobile sheets. A bare command
  focuses a local draft. **Freeze at first accepted submission**, including
  file-only input. This deliberately preserves zero-cost drafts. Opening a
  draft earlier does not reserve a checkpoint. Never route the question to
  the main composer, queue or native slash handler.
- Keep Web/Desktop overview collapsed on open, active first, three previews
  and View all. Preserve the mobile capsule with its chat icon, spinner and
  unread dot, independent scrolling, return-to-bottom and scoped menus.
  Closing a view hides it. No archive or restore workflow.
- Preserve the main stream, draft, files, pending actions, selection and
  scroll position. Use one ordinary child transcript and composer per scoped
  ID. Stop, queue, approvals, settings and reconnect target only that child.
  Never expose Side in Recents or delegated-agent controls.
- Only advertise creation on a persisted, authorized Standard Kernel root with
  eligible history. Keep Agent Team, draft roots, children and unsupported
  providers excluded. Native Fork remains unchanged until equivalent history
  isolation and permission enforcement are proven.
- Preserve explicit sharing via the existing guarded parent report for a
  running main Turn. Only the current Side user's request can authorize it.
  Never retry uncertain delivery automatically. For idle parents retain Add
  to main draft, preserving attachments and text without submitting. Never
  report automatically. No live-context synchronization or new progress tool.

## Fork boundaries

The ordinary [Session Fork](../../talos-rs/crates/orchestration/store/src/execution/turn/fork.rs)
copies visible history at a selected terminal Turn into an independent root.
Child creation uses the same execution log, checkpoints and Session authority
with a separate [reference projection](../../talos-rs/crates/orchestration/store/src/execution/turn/fork_history.rs).
Copying a full event stream would also copy live actions and display parent
messages in the child timeline.

1. Authorize the actor and direct parent, check the request identity and replay
   an existing admission before capturing new context.
2. Pin the source log and read the generation, active Turn checkpoint and
   completed Turn ranges from a consistent view. Use the latest safe completed
   message in the active Turn. Fall back to completed history when necessary.
   Reject creation if a requested snapshot has no eligible content.
3. Retain completed public messages and matched tool exchanges. Omit reasoning,
   unfinished groups, approvals, file identifiers, raw tool arguments and results.
   Use up to 16 finished Turns plus the active prefix, bounded to 128 messages
   and 1 MiB including any inherited history. Release the source gate before
   admitting the child. The parent continues independently.
4. Stage the immutable reference record at the start of the child's log. Commit
   the tree entry, log ranges, first input and admission receipt together.
   Revalidate scope and generation for inherited history. A delegated spawn
   also requires its direct caller to remain active at commit.
5. Load inherited context only into the Kernel's recent prompt window as
   reference material. Keep the child's own history, event IDs, compaction
   cursor, approvals and queue independent. Subsequent Turns and restarts
   read the saved prefix. Existing children without a prefix retain their own
   conversation. No later parent updates are injected.

```mermaid
sequenceDiagram
    participant U as Client
    participant S as Side service
    participant D as Session store
    participant K as Kernel
    U->>S: First question and request ID
    S->>D: Check owner, scope and replay
    alt Already admitted
        D-->>S: Existing child and Turn
    else First admission
        S->>D: Capture committed history while parent runs
        S->>D: Admit child with immutable prefix
        D-->>K: Read prefix and child input
    end
    S-->>U: Child Session and Turn IDs
    U->>S: Follow-up with child ID
    S->>D: Admit ordinary child input
    D-->>K: Same prefix plus child's own history
```

## Storage and API

- Reuse `child_sessions.root_id`, `parent_json` and `agent_path` for both
  relationships. The Side parent Turn identifies the selected cut. A delegated
  parent identifies the caller even when the cut uses an earlier Turn.
  Nullable `side_generation` distinguishes owner-controlled children and
  invalidates stale access after a root clear.
- Migration 0011 backfills missing Session titles from `side_title`, drops
  that column and adds nullable `sessions.fork_context`. This versioned
  descriptor stores the first record's byte length. The log record holds
  source Turn, generation, sequence and messages. Clearing or retiring a
  Session clears its descriptor. Upgrade writers together.
- Keep `session/side_chat` and the existing Side listing wire contract.
  Authorize title-only patch and deletion through the owning Session tree.
  Use the ordinary Session title. Never infer read receipts from Turn
  timestamps. Cross-device receipts remain tracked in [#425](https://github.com/apilots/talos/issues/425).
- `spawn_agent` accepts optional `forkTurns` with values `none` (default) and
  `all` (the bounded reference projection). Only unbound Standard Kernel
  Sessions support explicit inheritance. Model selection is independent.
  Resolve the source from the authorized caller. Use the runtime tool call ID
  scoped to the caller's Session and Turn for replay. Follow-ups keep the
  existing context.

## Verification

Exercise active capture, terminal fallback, nested inheritance, isolated
spawn, replay and concurrent admission. Compare actual Kernel requests with
public child history. Verify that a parent approval stays with its owner,
later parent messages stay out of the child and rename or deletion leaves
the parent independent. Check migration from existing titles and the Web
composer, tabs and overview.
