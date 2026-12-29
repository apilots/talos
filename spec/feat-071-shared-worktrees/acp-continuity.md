# ACP continuity across Git worktrees

[FEAT-071](design.md) · [Execution contract](execution.md) · [Delivery gates](plan.md) · Live checks on 2026-12-28

## Selected strategies

Keep the Talos Session ID, Project, visible timeline and latest task context across every switch. Resolve placement before first native startup. If verified cwd is unchanged, retain the native identity. For a changed cwd, including unbind, use the following version-specific strategies.

| Provider | On A → B | On B → A | Restart at A |
| --- | --- | --- | --- |
| Codex ACP V2 | Fork N1 into N2 at B | Fork **N2** into N3 at A | Resume N3 |
| Claude ACP V2 | Fork N1 into N2 at B | Fork **N2** into N3 at A | Resume N3 |
| Agy ACP V1 | Close idle attachment, Resume N1 at B | Close idle attachment, Resume N1 at A | Reopen N1, Load for replay |

Never reopen the original N1 on the return path after a fork. That transcript lacks the decisions made in B. Native fork leaves the original history available. It creates no new user-visible Talos Session, ownership claim or implicit Git cleanup.

Select the strategy from provider, negotiated protocol, tested adapter version and actual capabilities. Treat new or unverified combinations as unsupported for automatic relocation. An unavailable adapter, missing cursor, uncertain native outcome or failed verification preserves the previous state where possible and blocks further edits. A new conversation with a reviewed handoff requires explicit user consent.

## Talos integration results

The integrated service exercised A → B → omitted B → unbind to A → restart at A on Kernel, Codex, Claude Code and Agy. All 20 checks passed using temporary repositories and separate service state. Each step verified a relative shell write, physical directory, local marker, absence of the write in the other checkout and recall of conversation-only values. The test also compared the checkout preview and saved native binding. Codex and Claude used N1 → N2 → N2 → N3 → N3. Agy reused N1.

[Native verification](../../talos-rs/crates/agent/provider-acp/src/native/relocation.rs) compares ordered user and assistant message digests across both checkouts. It folds chunks and snapshots without the activity page size bound. V2 requires a forkable cursor at the last recorded assistant ID. Agy V1 can omit IDs, so Talos compares independent Load replays at A and B before attaching with Resume. An empty or mismatched replay blocks publication. These checks cover observable messages. The conversation-only facts in the real runs separately exercise recall.

The [relocation path](../../talos-rs/crates/orchestration/service/src/workspace/worktree/relocation.rs) checks eligibility before mutation. Native transfer parks the source before the remote effect. Checkout and native publication use the same transaction. An ambiguous failure keeps the original binding and blocks the next prompt. Recover to the original path or explicitly approve fresh context from the existing warning. No automatic second fork, native deletion or handoff transcript is generated. A provider may retain an unattached native fork after a lost response.

## Live evidence

[Adapter registry](../../talos-rs/crates/agent/provider-acp/src/provisioning/registry.rs) · [Test baseline 0114a0ad1](https://github.com/apilots/talos/commit/0114a0ad14436796b1bbfd055f06ef0b5fa62868) · [Design baseline cfa33b73a](https://github.com/apilots/talos/commit/cfa33b73a6b29be45bee1a2b11709bbf21402296)

Each provider used a disposable repository with distinct markers in the same relative file in the original checkout A and linked worktree B. Only the initial message supplied the first random code. A second code appeared only in B. Subsequent prompts omitted prior codes and destination paths. Each live Turn reported physical shell cwd, read the local marker, wrote a distinct relative file and recalled the codes seen so far. Disk checks confirmed the expected file contents and no matching write in the other checkout.

| Installed client and tested endpoint | A | B | Return to A | New adapter process |
| --- | --- | --- | --- | --- |
| Codex CLI 0.174.0, `codex-acp` 2.14.1 | N1, first | N2, both | N3, both | N3, both |
| Claude Code 2.1.326, `claude-agent-acp` 0.117.1, Agent SDK 0.3.341 | N1, first | N2, both | N3, both | N3, both |
| Agy 1.6.4 | N1, first | N1, both | N1, both | N1, both |

- **12/12 live steps passed.** Codex and Claude used latest-position `session/fork`. Agy used `session/resume` for the two moves and `session/load` after restart. IDs are symbolic per row.
- **4/4 additional replay checks passed.** For Codex and Claude, resolve a forkable cursor immediately after the last assistant message in each source, fork with that explicit cursor, close, then replay the target. The first cut retained only the first code. The second retained both. These were separate replay checks. Production should use the exact boundary.
- **4/4 native Codex Turns passed.** Within one App Server thread, `turn/start` with A, B, omitted, A produced A, B, B, A. Command events, disk writes, reported paths and code recall agreed. This informs Kernel semantics. Talos uses the ACP adapter for Codex.
- **Kernel baseline.** All 17 selected Service, Kernel and Tools tests passed on 0114a0ad1. One Session patch test reported a Nextest LEAK and passed cleanly on its isolated rerun. Directory resolution and tool policy paths were unchanged at cfa33b73a. Phase 0 did not exercise a live Kernel model. See the [Phase 0.5 live Kernel run](phase-05-results.md).

These checks establish provider-side shell placement and short-context continuity. Returning to A simulated the destination of unbind. Talos did not execute an ACP Unbind, transfer a checkout claim or commit native state during the probes. Independent file tools, project instructions, approval changes, compaction and crash recovery remain integration gates.

### Phase 0.5 follow-up

The [second live matrix](phase-05-results.md) passed 15/15 direct steps including B/pkg, explicit V2 fork cursors in both directions and warm V1 resume. The Talos checks separately test initial placement, idle Unbind and the next relative write. The existing guard keeps the original checkout on conflict. Never drop the guard to make a transition appear successful. Require a verified candidate, a committed Session binding before continuing.

**Switch at idle.** Check the current Session before changing its native cwd. Keep the existing binding if the transition cannot be verified.

### Protocol constraints

[ACP V2 resume](https://agentclientprotocol.com/protocol/v2/schema) requires the client to send the Session's working directory. The agent may reject a mismatch with `-32602`. An extra workspace root broadens scope while relative paths still use `cwd`. Do not treat a shell `cd`, `--add-dir` or adapter acceptance of a mismatched resume as a portable switch.

[ACP fork](https://agentclientprotocol.com/rfds/session-fork) accepts a destination `cwd`. The agent may reject a different directory. The capability is optional and unstable in the [pinned schema](../../talos-rs/Cargo.lock) (1.25.0). A fork returns a new ID and can retain conversation history even if the response contains no messages. To inspect history, use V2 resume with replay or V1 load. A source cursor identifies the boundary before which history is copied. Cursors belong to their Session. Re-resolve on the fork.

### Codex

- [App Server](https://developers.openai.com/codex/app-server) can override `cwd` on `turn/start` for the same thread. `thread/fork` copies stored history through an optional `lastTurnId`. Local `codex fork --help` also exposes `-C`. The [Codex app Handoff](https://developers.openai.com/codex/app/worktrees) can move Git work between copies, which exceeds the requested placement semantics.
- The pinned [V2 fork handler](https://github.com/agentclientprotocol/codex-acp/blob/56c0e719d02c86999245c9c1a7ebff36a926ad47/src/CodexAcpServer.ts#L2687-L2695) forwards the request to [SessionFork](https://github.com/agentclientprotocol/codex-acp/blob/56c0e719d02c86999245c9c1a7ebff36a926ad47/src/SessionFork.ts#L39-L69), which refreshes skills, creates target-specific configuration and passes the requested `cwd` and resolved Turn to `thread/fork`. `excludeTurns` controls the response payload.
- [Resume](https://github.com/agentclientprotocol/codex-acp/blob/56c0e719d02c86999245c9c1a7ebff36a926ad47/src/CodexAcpClient.ts#L774-L799) also forwards `cwd`. This is insufficient to guarantee a live thread moved, particularly under the V2 contract. Prefer fork through ACP. Revisit same-ID moves if a supported adapter operation exposes the App Server behavior and reports the resulting root.

### Claude Code

- [Claude worktrees](https://code.claude.com/docs/en/worktrees) documents `EnterWorktree` with a path and `ExitWorktree`. Native tools can change location inside a conversation when enabled. External paths can require approval. Hook project roots may stay at the launch directory. Native isolation can restore a previous worktree on ordinary resume. CLI `--fork-session` starts the fork in the launch directory. [Session management](https://code.claude.com/docs/en/sessions) describes cross-worktree lookup.
- [Live V2 resume](https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/v2/agent.ts#L745-L799) explicitly checks the original cwd. An offline start follows another code path. Neither provides a reliable same-ID relocation contract. Calling a native tool alone can leave the adapter and Talos pointing elsewhere.
- [Transcript fork](https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/fork-session.ts#L220-L245) allows the target workspace to differ. [V2 setup](https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/v2/agent.ts#L621-L653) validates the target, copies the transcript and starts the new ID with the supplied parameters. Check effective permissions again, since the adapter can carry mode across. Test both Talos-managed directories and conversations previously isolated by Claude.

### Agy

[Google's ACP documentation](https://antigravity.google/docs/ide/extensions/acp/#sessions) explicitly describes reopening an existing conversation in another directory and running subsequent shell commands there. Resume skips history replay. Fork copies the conversation into a new ID and can use a message boundary. The live V1 round trip retained the same identity.

Treat this as a version-specific Agy V1 behavior. Verify independent file tools, permissions, hooks and Talos restart separately. If reopening changes the runtime but verification fails, fence the Session and re-establish the previous verified directory before proceeding. Do not silently chain a fork after an ambiguous outcome. Reassess on V2 negotiation.

## Integration with current Talos

1. [Management](../../talos-rs/crates/agent/provider-acp/src/binding.rs) and [startup / live reuse](../../talos-rs/crates/agent/provider-acp/src/session.rs) enforce the [saved native cwd](../../talos-rs/crates/common/agent-protocol/src/acp_binding.rs). Keep strict validation for normal admission. Only an explicit, verified transition may change the saved value.
2. The [Harness](../../talos-rs/crates/agent/harness/src/recovery.rs) blocks ordinary public native forks from a managed checkout to avoid two owners. [Native fork](../../talos-rs/crates/agent/provider-acp/src/native.rs) currently sends and stores the **source** cwd. The [V2 and V1 connection layer](../../talos-rs/crates/agent/provider-acp/src/connection/handle.rs) already accepts a cwd. Reuse the protocol calls and exact cursor resolver for an internal transition. Keep the public fork guard. Do not manufacture a second Talos Session or a second claim on the source.
3. The [execution Store](../../talos-rs/crates/orchestration/store/src/execution/native_bindings.rs) projects one current native binding per scope. The [visible timeline](../../talos-rs/crates/orchestration/service/src/sessions/history.rs) and native transcript have different owners. Retaining the UI history alone cannot restore model context.

## Context and recovery contract

- **Prepare.** After the CLI returns pending, wait for the requesting Turn to settle and verify idle, including children, input requests and background work. Pin the latest completed boundary, old binding revision and target Git identity. Keep the old binding during preparation. A completed CLI request is not a completed move.
- **Preserve meaning.** For a fork use the existing exact boundary resolver. Never silently fork the latest history for an unresolved historical cutoff. Preserve native compaction summaries when supplied by the provider. Missing cursor, missing transcript or a partial copy blocks the automatic path. For a same-ID reopen verify history continuity separately from whether messages were replayed to the client.
- **Refresh workspace facts.** Supply the new path, branch, base revision, work left at the prior path and pending task. Reload local instructions, policy and tool roots. Treat previous paths and file contents as historical. Read target files again. Never carry approvals, secrets, live jobs or uncommitted edits. A fork cannot guarantee identical hidden state or cache retention.
- **Publish once.** Verify target, native identity and permissions before admitting edits. Persist the Session checkout, native binding and receipt together under an expected revision. For a changed ID retain a scoped mapping from earlier Turn ranges to the old native ID and its original cursors. Record new Turn anchors as they occur. Use replay to validate native anchors within the correct segment. Reject stale callbacks. Keep the same Talos ID and avoid appending the copied history twice. A return from B to A must include the work discussed in B. Never blindly reactivate A's obsolete transcript.
- **Recover.** Remote operations cannot join the Store transaction. Record the operation stage and candidate ID when known. Reconcile interrupted transitions before accepting prompts. If rollback cannot be verified, park the Session for recovery. Preserve both directories. No automatic deletion or duplicate task execution.
- **Last resort.** Only with user consent, start a fresh native context using a reviewed handoff with goal, decisions, relevant paths, unresolved work and checks. Retain the prior timeline and disclose the missing native context. If this cannot be done safely in place, offer a fresh Talos chat. Never reconstruct private reasoning.

## Live reuse and historical boundaries

1. [Live Session reuse](../../talos-rs/crates/agent/provider-acp/src/session.rs) checks the saved revision, directory and native ID. Compare the actual attached ID, canonical cwd and placement revision **before** replacing cached metadata. A change invalidates the live handle even for the same Agy ID. Close the idle attachment, reacquire at the verified destination and reject late callbacks from the old attachment. If close or reopen is uncertain, stop until reconciled. Exercise a warm adapter with unchanged instructions so an unrelated restart cannot mask failure.
2. [TurnBoundary](../../talos-rs/crates/agent/provider-acp/src/native.rs) can lose the last assistant anchor after a trailing tool or thought event. A cancelled Turn may have none. Require the exact boundary of the last settled source Turn before V2 relocation. Use the settled requesting Turn when it invoked the CLI. No fallback to an older Turn, latest position or inferred text match. Return an actionable blocked outcome if unavailable.
3. Archive the closed range with its original native ID, cwd, scoped Talos Turn IDs and native message anchors alongside the [current binding](../../talos-rs/crates/orchestration/store/src/execution/native_bindings.rs). Preserve one active binding for ordinary lookup. Replay alone cannot recover Talos Turn IDs. Resolve a permitted historical fork against the owning segment, re-resolving the exact native cursor there. A missing source blocks that fork. Preserve public managed-checkout restrictions. Apply Session reset and retention rules to the archive.
4. Stage candidate data without independently saving it over the current binding. Use the [placement commit](design.md#recovery-and-cleanup) to publish the new segment, revision and claim. Reject stale ordinary saves as well as stale callbacks. A lost native response can leave an unresolved candidate. Do not send another fork or user prompt until reconciled.

### Recovery without the source checkout

If the saved path is gone, first attempt a verified transfer using available native history. If that is impossible, the existing recovery action may explicitly confirm that the next send will start a new native context. Only an authenticated user may approve this fallback. Archive the old binding and atomically record the verified replacement directory or unbind plus the need for a fresh native start. This recovery step requires no running adapter. Preserve the visible timeline and drafts. Do not dispatch an edit automatically. Without confirmation preserve the binding and recovery warning. Never use this fallback for an ordinary CLI switch. A lost response or failed rollback also activates the existing recovery warning through Status, even if the directory exists. First reconcile or stop the affected attachment and verify no old work is still running. If the outcome remains unknown after quiescence, the authenticated owner can confirm Rebind or Unbind with a fresh-context reset. Retire the obsolete attachment generation, quarantine its unresolved candidate and reject late saves. Never retry a lost fork blindly. If work may still be active, leave the warning and retry available until it stops.

## Regression and release checks

Use a disposable original checkout A and linked worktree B with different markers at the same relative path and different project instructions. Run each supported version separately.

1. Finish a Turn in A containing a unique recall fact absent from files and later instructions. Capture the native ID and exact boundary. Repeat with a compacted history.
2. Move to B and check expected ID continuity or change. Verify recall, relative reads, first write, shell cwd, permissions, preview, project instructions and untouched A. Repeat after process restart. Check old timeline pagination and historical fork boundaries.
3. Unbind back to the verified original directory. Verify facts learned in B survive. Confirm the previous checkout remains intact and the Session is unbound. Repeat with the old worktree missing.
4. Exercise occupied target, pending approval, live child, missing cursor, permission denial, interrupted native response and crash before Store commit. Require one outcome, no unexpected write, no duplicate transcript and no implicit cleanup.
5. Without restarting Agy, exercise a stale live handle on A after the stored ID remains N1 at B. Verify the first relative write in B. For V2 include a source Turn ending in a tool event, then a valid assistant boundary. After unbind and restart, test permitted historical forks from N1 and N2, missing source history and reset. Verify that a stale save cannot overwrite N3.
6. Include Claude's native isolation flag and external checkout approval, Codex's preexisting loaded thread, and Agy's shell versus file tools. Repeat the live matrix on adapter upgrades and record installed and bundled versions.
