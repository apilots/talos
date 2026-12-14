# ACP capability matrix

**Status** active · **Baseline** [Talos #287 at 7976abc79][baseline] · 2026-12-14

[Configuration](#configuration-and-permissions) · [Turns](#turns-approvals-and-tools) · [Library](#attachments-and-library) · [Recovery](#history-recovery-and-native-work) · [Context](#usage-context-and-memory) · [Priorities](#remaining-work-by-priority)

[Provider design](../feat-065-acp-harness/design.md) defines the integration, and [Completion design](../feat-066-acp-capability-completion/design.md) specifies the unified follow-up across Codex, Claude, and Agy.
This inventory identifies where a Talos action stops working on a personal Worker.
It changes no runtime contract. A Provider compiled into the Worker still needs a
working adapter, credentials and an eligible model.

| Profile | Adapter baseline | Protocol in this inventory | Evidence limit |
| --- | --- | --- | --- |
| Codex | [codex-acp 2.14.1][codex] | V2 | Options depend on session configuration and account. |
| Claude | [claude-agent-acp 0.117.1][claude] | V2 | Claude Code uses its own SDK, credentials and model routing. |
| Agy | [Antigravity CLI 1.5.30][agy] | V1 | Hydrogen Low. [#285][review] covered an approved write. [#287][agy-fix] verified discovery, two Turns across restart and history. |
| Pi | [svkozak/pi-acp 0.0.36][pi] with Pi 1.10.0 | V1 | Community adapter. Private extensions require explicit support. |

Talos uses the [shared SDK connector][connection]. Only Agy and Pi enable
negotiated V1. A future V2 negotiation requires reassessing their rows.

**Reading the tables** · ✓ mapped · ◐ limited · ✗ unavailable · ? insufficient evidence.
A check marks an implemented path. Real adapter checks are identified separately.
The constraint column identifies the limiting layer. These labels are scoped to the versions above.

- **Upstream** — the pinned adapter lacks the necessary operation, data or guarantee.
- **Talos** — the adapter offers a usable signal or operation that Talos does not consume fully.
- **Policy** — a deliberate product, ownership or safety boundary. Changing it needs a decision.
- **Verify** — a declaration, fixture or related feature alone cannot establish end-to-end behavior.

## What shipped in [#287][agy-fix]

| Path | Observed result | Remaining limit |
| --- | --- | --- |
| Cold discovery | Seven real Agy lookups returned eight models each. Three before creation and four in the Agent Workspace produced two new/close pairs and no prompts. | Agy retained one database per probe. Expiry, eviction or restart can create another. |
| Prompt delivery | All four adapters received only the new user text on an unchanged second Turn in the isolated runs. Agy recalled the initial build ID and identity after restart. | This verifies payloads. Only the model service can establish a cache hit. |
| History and titles | Native history was read on all four. Agy preserved user text and a clean title. [Replay tests][replay-tests] cover literal tags and CRLF labels. | The isolated runs blocked optional Codex and Claude title inference. Only fallback titles were exercised there. |
| Binding and Fork | [Worker tests][worker-tests] check child instructions on resume. [Memory tests][memory-tests] cover rejection, retry, change and removal. | Fork still requires an exact cursor. Empty revisions are omitted. Older strict readers may reject a non-empty revision. |

## Configuration and permissions

| Talos action | Codex | Claude | Agy | Pi | Constraint |
| --- | :---: | :---: | :---: | :---: | --- |
| Create, edit, disable or delete an Agent | ✓ | ✓ | ✓ | ✓ | **Policy** · Bind the Provider at creation. Deleting a definition does not erase vendor history. |
| Isolate each Agent Workspace and bind a project cwd | ✓ | ✓ | ✓ | ✓ | **Policy** · Each Agent has a separate directory. Only eligible ordinary Sessions take a project cwd. Directory isolation alone does not sandbox tools. |
| Save Provider defaults on a Worker | ✓ | ✓ | ✓ | ✓ | Settings writes `agent.providers` via configuration management. Only supported overrides apply. |
| Choose a model before the first Turn | ◐ | ✓ | ✓ | ✓ | Codex options can be disabled. Agy and Pi probe an unprompted Session when `session/options` is absent and close is supported. Agy returned eight models before creation, before the first Turn and after restart. |
| Switch an advertised model in a Session | ✓ | ✓ | ✓ | ✓ | [Agy][agy-mode] confirmed the switch from Neon to Hydrogen before the prompt. An empty model ID inherits the native choice. |
| Select reasoning effort | ◐ | ◐ | ◐ | ◐ | **Talos** · The picker projects current `thought_level` choices across models. [Claude effort][claude-effort] varies by model. Agy Hydrogen exposed four levels and confirmed `light` → `low` for Hydrogen. |
| Route through arbitrary Talos LLM credentials | ✗ | ✗ | ✗ | ✗ | **Policy** · Native model groups can appear in the picker. Native clients own routing and credentials. |
| Edit vendor login and model-source settings | ✗ | ✗ | ✗ | ✗ | **Policy** · [Codex][codex-router] and [Claude][claude-api] expose provider operations. Talos leaves native account and configuration ownership with the user. |
| Ask for approval | ✓ | ✓ | ✓ | ✗ | [Mode mappings][permissions] · `workspace-write`, `default`, `default`, respectively. Agy paused a file write for approval. |
| Approve for me | ✓ | ✓ | ◐ | ✗ | `agent`, `auto`, `auto`. **Verify** · Agy mode selection does not prove enforcement during execution. |
| Choose Full access | ✓ | ✓ | ✗ | ◐ | `agent-full-access`, `bypassPermissions`. **Upstream** · Agy Turbo is not a Session mode. Pi inherits process access and displays a fixed value. |
| Reset a permission override | ✓ | ✓ | ◐ | ✗ | Talos retains the prior native ID even when it has no Talos label. Pi has no mode override to clear. |

The [permission picker][mode-ui] uses the Talos modes intersected with native choices.
[Codex][tc], [Claude][tl], [Agy][ta] and [Pi][tp] own the mappings. Extra native
profiles such as Codex read-only or Claude plan are outside the three Talos choices.
[Agy][agy-mode] `accept-edits` does not authorize unrestricted commands. An already configured
Agy process that skips permissions reports fixed Full access. Talos never adds that flag.
The [catalog][catalog] prefers live options. After first discovery, an empty inherited
selection follows the reported effort without overriding explicit choices.
Only successful V1 new/close probes are cached. [The cache][catalog] coalesces
concurrent requests across temporary Providers for up to ten minutes and 128
entries per process. The key covers state root, launch configuration, Provider,
user and Workspace. Live options and native `session/options` bypass it.
Agy omits closed probes from `session/list`. Talos leaves its storage untouched.

## Turns, approvals and tools

| Talos action | Codex | Claude | Agy | Pi | Constraint |
| --- | :---: | :---: | :---: | :---: | --- |
| Multi-Turn chat, streamed replies, tool events and foreground stop | ✓ | ✓ | ◐ | ✓ | Agy resumed the same Session, completed a write and acknowledged cancellation during approval. **Verify** · Mid-stream stop during generation. |
| Queue the next message | ✓ | ✓ | ✓ | ✓ | The [chat queue][queue] can hold a message for a later Turn. |
| Steer a running Turn | ◐ | ◐ | ✗ | ✗ | **Talos** · The [Turn loop][turn] supports V2 delivery after acknowledgement. Talos rejects mid-Turn V1 input. [Agy accepts concurrent prompts][agy-work] and [Pi offers a private extension][pi-steer]. Native delivery can be deferred. |
| Accept, deny or cancel a live permission request | ✓ | ✓ | ◐ | ◐ | Agy completed a write after one-time approval. **Verify** · Explicit denial. **Upstream** · [Pi extensions][pi-permission] may ask. Ordinary Pi writes need not ask. |
| Continue a pending approval across process loss | ✗ | ✗ | ✗ | ✗ | **Upstream** · The original responder is connection-bound. **Policy** · Reject a stale reply. A journal entry cannot grant permission. |
| Answer a native question with a form | ◐ | ◐ | ✗ | ✗ | **Talos** · [One compatible text, choice or boolean field][interaction] in V2 only. No URL or multi-field forms. [Agy offers elicitation or chat fallback][agy-work]. Talos V1 does not advertise forms. Pi extension confirmations use permission requests. |
| Execute Talos dynamic tools or select a Kernel Skill | ✗ | ✗ | ✗ | ✗ | **Policy** · Native tools and slash commands run in the adapter. Kernel tool registration and Skill selection are separate. |
| Supply Talos-managed MCP servers to a native Session | ✗ | ✗ | ✗ | ✗ | **Policy** · Talos does not export its tool registry or MCP configuration. Native MCP support alone does not establish authorization. |

[Claude's question encoder][claude-form] adds a custom answer field even for one
single-choice question. That shape exceeds the Talos form contract. A compatible
single-field request and the full `AskUserQuestion` tool have different coverage.

## Attachments and Library

| Talos action | Codex | Claude | Agy | Pi | Constraint |
| --- | :---: | :---: | :---: | :---: | --- |
| Image input | ✓ | ✓ | ? | ✓ | **Verify** · All advertise image input. The selected model must accept it. |
| Document input | ◐ | ◐ | ? | ◐ | **Upstream** · [Codex][codex-blob] can turn binary resources into Base64 text. [Claude][claude-blob] restricts binary types. [Pi][pi-prompt] disables embedded context by default and passes only a description of blobs when enabled. |
| Audio input from the composer | ✗ | ✗ | ◐ | ✗ | **Upstream** · Only Agy advertises audio here. [Codex][codex-input] rejects it. **Talos** · The [Provider][input] can encode it. The [Web picker][picker] offers only image and file categories. |
| Video prompt | ✗ | ✗ | ✗ | ✗ | **Talos** · Typed input rejects video for all profiles. [Agy documents video attachments][agy-work]. Its accepted wire format still needs verification. |
| Retain accepted input files in Library | ✓ | ✓ | ✓ | ✓ | Talos owns the input references. A file in Library does not prove the model received its bytes. |
| Import inline tool output | ◐ | ◐ | ◐ | ◐ | **Upstream** · Requires actual PNG, JPEG, WebP or PDF bytes. **Talos** · [Import][files] validates MIME, size and count. [Claude PDF Read][claude-tool] can return a placeholder without bytes. |
| Publish a new Workspace file | ◐ | ◐ | ◐ | ◐ | **Policy** · Requires a successful non-project Turn at the Workspace root and a completed foreground tool reporting a structured addition. [V1 diffs][v1] with no old text can qualify. |
| Discover arbitrary Shell, project or background writes | ✗ | ✗ | ✗ | ✗ | **Policy** · No directory scan or automatic import from arbitrary paths, replay or background previews. A Shell tool that emits a qualifying addition follows the preceding row. |

[File publication][output] reads final authorized bytes once per path, excluding
links, hidden files and Talos state. A provider that omits an addition leaves no
reliable association between the file and the Turn. The [Claude case][review]
covers three successful document writes. An approved Agy write produced identical
Workspace and Library bytes, including after a service restart.

## History, recovery and native work

| Talos action | Codex | Claude | Agy | Pi | Constraint |
| --- | :---: | :---: | :---: | :---: | --- |
| Persist Talos history and reuse one Agent Session | ✓ | ✓ | ✓ | ✓ | The Harness owns the journal independently of native retention. Direct Agent chat has no project binding. |
| Preview native history | ✓ | ✓ | ✓ | ✓ | [Read-only preview][cursor] needs an idle Session and a bounded transcript. Talos pairs the last closing marker with the nearest opening marker to preserve preceding user text. Preview does not import files. |
| Reopen a surviving native Session | ✓ | ✓ | ✓ | ◐ | V2 resumes. [Agy][agy-sessions] resumed across restarts and loaded history separately. [Pi][pi-load] drains replay using its saved mapping. Missing bindings fail explicitly. |
| Retry an interrupted Turn automatically | ✗ | ✗ | ✗ | ✗ | **Policy** · A restored Session cannot prove the prior command had no side effects. No automatic prompt replay. |
| Suggest a Talos title | ✓ | ✓ | ✓ | ✓ | Accept native suggestions or fall back to visible input. Manual titles take precedence. |
| Preserve literal Workspace markers in fallback titles | ◐ | ◐ | ◐ | ◐ | **Talos** · [Title filtering][workspace] still splits at the first opening tag, even in user text. This affects title suggestions separately from history. |
| Propagate a rename back to the vendor | ✗ | ✗ | ✗ | ✗ | **Policy** · Talos owns local Session titles and does not mutate vendor-side titles, even where [Codex][codex-router] or [Claude][claude-management] expose title mutation. |
| Close a native attachment or clear the Talos binding | ✓ | ✓ | ✓ | ✓ | [Close and Clear][session] have separate scopes. Clear removes Talos binding data. |
| Delete vendor history on Talos Clear | ✗ | ✗ | ✗ | ✗ | **Policy** · Codex, Claude and Pi offer deletion. Talos does not issue it. Agy did not advertise it. |
| Fork at an exact completed Turn | ◐ | ◐ | ? | ✗ | **Talos** · See cursor constraint below. **Verify** · [Agy supports message-level forks][agy-sessions]. Matching replay IDs and cursors remain unproven. **Upstream** · Pi has no fork. |
| Fork a Worker-managed Git worktree | ✗ | ✗ | ✗ | ✗ | **Policy** · The [Harness][fork] rejects new native forks before publication. A child has no independent checkout binding. |
| List background work, preview output and stop one item | ◐ | ◐ | ✗ | ✗ | **Talos** · [Activity][activity] uses V2 snapshots. Stop requires the current kind, ID and cancel capability. **Upstream** · Codex terminal cancellation does not imply arbitrary tool cancellation. **Upstream** · Neither V1 profile here supplies the V2 work snapshot. **Talos** · The V1 bridge only cancels the foreground prompt. |
| Recover background control after reconnect | ◐ | ◐ | ✗ | ✗ | **Upstream** · Only a re-reported item can be controlled. [Codex resume][codex-snapshot] can report a fresh snapshot. **Talos** · No V1 work mapping. See process-loss case below. |
| Observe native child Sessions | ◐ | ◐ | ✗ | ✗ | **Talos** · [V2 parent work items][work] can show child state. No independent child event stream, history or approval routing. **Upstream** · [Claude restricts child operations][claude-child]. |
| Schedule native children as Talos Agents | ✗ | ✗ | ✗ | ✗ | **Policy** · Native child IDs do not identify registered Talos Agents or grant cross-Worker authority. |

**Fork.** [Codex][codex-cursor] and [Claude][claude-cursor] can emit a cursor
*before* the next user message. [Talos][cursor] accepts only a forkable *after* cursor
on the recorded final assistant message. The last reply may match while an
earlier Turn fails. Never silently fork at the latest point. Cancelled or overflowing
replay reserves the native ID through setup and any supported close. An unconfirmed
close blocks only that ID until disconnect.

**Process loss.** [Claude 0.117.1 can resume without reporting a surviving shell][review].
[Native snapshots][claude-tasks] and [Talos work state][work] cannot recover a missing
handle. A warm Worker shows previously active missing items as unknown and disables
stop. A cold Worker has only the new snapshot. Graceful terminal cancellation
does not guarantee cleanup after a forced exit.

## Usage, context and memory

| Talos action | Codex | Claude | Agy | Pi | Constraint |
| --- | :---: | :---: | :---: | :---: | --- |
| Read authentication status | ✓ | ✓ | ✗ | ✗ | **Upstream** · Neither V1 profile advertises standard `auth/status`. Agy logout is a separate capability. |
| Read quota | ◐ | ◐ | ✗ | ✗ | [Account projection][account] depends on reported pools. [Claude values][claude-quota] can be absent or stale. No V1 quota mapping. |
| Record per-Turn token counts | ◐ | ◐ | ◐ | ✗ | [Settlement][output] reads optional idle usage or V1 prompt usage. Agy reported usage for a completed write and omitted it on a quota response. **Upstream** · [Pi][pi-result] returns only a stop reason. |
| Display native context-window occupancy | ✗ | ✗ | ✗ | ✗ | **Talos** · Turn token counts cannot give remaining context. The [V1 bridge][v1] and [V2 output][output] omit window updates from [Codex][codex-window], [Claude][claude-window], [Agy][agy-changes] and [Pi][pi-usage]. |
| Request compaction through Talos | ✗ | ✗ | ✗ | ✗ | **Talos** · [Explicit compaction][session] is rejected. [Codex][codex-compact], [Claude][claude-compact] and [Pi][pi-compact] have native commands. **Verify** · Agy ACP invocation. |
| Supply Workspace identity and read Memory | ✓ | ✓ | ✓ | ✓ | [Prompt assembly][prompt] keeps the Agent Workspace independent of the optional project cwd. |
| Deliver stable instructions as native `systemPrompt` | ✓ | ✓ | ✗ | ✗ | **Upstream** · The tested Codex and Claude profiles advertise the field. The Agy and Pi profiles use a marked fallback. Both SDK paths check the capability at runtime. |
| Send only changed Memory | ✓ | ✓ | ✓ | ✓ | [Workspace projection][workspace] uses the [Kernel memory renderer][memory]. Only successful foreground completion advances the saved revision. |
| Refresh edited identity on an already attached Session | ◐ | ◐ | ✓ | ✓ | **Talos** · Native instructions are read on create or resume. Fallback instructions are compared on the next new Turn. Neither changes an active Turn. |
| Run Kernel Reflection or Dream on native transcripts | ✗ | ✗ | ✗ | ✗ | **Policy** · [Worker assembly][factory] keeps native transcripts out of the built-in LLM. |
| Synchronize native memory with Talos Memory | ✗ | ✗ | ✗ | ✗ | **Policy** · Context injection grants no authority to import or overwrite either memory store. |

[Session setup][session] appends stable instructions to the adapter's own system
prompt when supported. Otherwise the first or changed instructions follow the
user blocks as an embedded resource or marked text. Memory changes follow the
same user blocks on both paths. A revision tracks delivery, not permanent
retention by the model. Mid-Turn input and approval replies do not resend context.

## Remaining work by priority

P0 covers potentially misleading execution outcomes and baseline verification closure.
P1 covers core interactive and long-session workflows, and P2 adds polish or deferred extensions.
P0–P2 items for **Codex, Claude, and Agy** are tracked in [Completion design](../feat-066-acp-capability-completion/design.md) (Pi inherits shared ACP fixes without blocking on Pi-private extensions).
Priorities are follow-up recommendations; no new merge blocker was established by the `#287` inventory baseline.

| Priority | Profile | Status and owner | Next acceptance check |
| --- | --- | --- | --- |
| P0 | Agy | **Verify** · A prior quota reply ended with `end_turn`, which also advances `ContextRevision` and records `TurnBoundary`. | Compare a quota response with a real success. Map an explicit failure signal if present so context revision and fork boundaries stay uncorrupted. If only prose differs, report the adapter limitation and avoid string matching or retries. |
| P0 | Claude | **Upstream** · A surviving shell may be absent after process loss. **Talos** · Unknown work already loses its stop action. | Preserve that guard. Check graceful close (`with_terminal_stop_grace`) and forced loss separately. Restore control only for a re-reported, cancellable ID. No second process supervisor. |
| P0 | Agy | **Verify** · Mid-generation stop, explicit write denial, `auto` availability/enforcement, mode reset, native fork, and V1 `elicitation` / `UsageUpdate` / `session.compaction` + `/compact` / concurrent steering probe. **Talos** · `native_title` still uses `split_once` on literal workspace markers. | Verify denied writes leave no file, cancellation permits the next Turn, and record V1 `elicitation`, `UsageUpdate`, `/compact`, steering, and fork capabilities. Preserve literal markers in `native_title`. |
| P1 | Claude, Codex, Agy | **Talos** · Multi-field input is missing (`UserActionParams::Form`). Single-question+custom fits `Question`; Agy also needs V1 elicitation verification. | Align 1-question+custom onto existing `Question` in `provider-acp`, and add universal Talos `UserActionParams::Form` (`Submitted`/`Cancelled`, adapted by both Kernel and ACP Providers). Test Claude `AskUserQuestion`, Codex forms, Kernel Form parity, and cancellation. |
| P1 | All | **Talos** · The picker applies one model’s effort choices to every model. | Isolate observed `thought_level` choices per model; keep unobserved models as inherit and retain pre-prompt validation on switch. |
| P1 | Codex, Claude, Agy | **Talos** · Context occupancy (`UsageUpdate`) is dropped, `CompactionUpdate` is unmapped, and `/compact` (`AcpSession::compact()`) is rejected. | Project `UsageUpdate` into `ContextUsage` separately from Turn counters. Map `CompactionUpdate` and translate Talos `/compact` inside `provider-acp` (no upper-layer command/schema changes; unsupported engines return `InvalidRequest`), plus align `Compaction` settlement with `Run`. |
| P1 | Codex, Claude, Agy | **Talos** · Only an `after` cursor on the final reply is accepted. **Verify** · Agy native fork. | Prove strict adjacency during replay before accepting a `Before` boundary. Verify the child excludes the next request and reject ambiguous anchors. Verify Agy replay IDs and fork cursors. |
| P1 | Agy, Codex, Claude | **Talos** · V1 path rejects steering; V2 steering races need regression coverage. | Support concurrent steering on Agy V1 (when verified) without starting a second Turn or resending context; verify ordering, cancellation, and race-to-idle on V1 and V2. |
| P2 | Codex, Claude | **Talos** · Edited `IDENTITY.md` is read only on create/resume. | Track `systemPrompt` instruction fingerprint in `Binding.context` and reattach cleanly on the next idle Turn when edited. Never interrupt running work. |
| P2 | Codex, Claude, Agy | **Verify** · Library coverage depends on actual file events. | Compare bytes on disk and in Library for one authorized addition per adapter. Distinguish absent metadata from a rejected path. Keep arbitrary file scans out of scope. |
| P2 | All | **Verify** · Real Codex and Claude generated titles. | Confirm native title updates when inference is enabled, preserving manual titles and fallback titles after reconnect. |
| P2 | Agy | **Talos** · Typed video input and Agy audio/media verification. **Verify** · End-to-end media support. | Verify image, PDF, audio and video separately against Talos's existing attachment contracts with a compatible model (without altering Talos Web composer categories for one vendor). Library storage alone is insufficient. |
| P2 | Pi | **Talos** · Pi private `_session/steering` extension. | Deferred community extension; enable only if explicitly scoped later. |

### Upstream limits by profile

| Profile | Upstream constraint in the reviewed version |
| --- | --- |
| Codex | Configurable discovery, binary input conversion and cancellation limited to native targets. |
| Claude | A missing background handle cannot be recovered from the journal. Some PDF results omit bytes. Quota data can be incomplete. |
| Agy | No selectable Turbo equivalent, native system prompt or advertised standard account/quota query in this profile. Closing a discovery Session can retain a DB file. |
| Pi | No fork or per-Turn usage in the prompt result. No enforcement of the three Talos permission modes. The process owns access. Embedded binary input is limited. |

Keep vendor extensions in their Provider and shared protocol handling in ACP.
Do not count product boundaries as mapping defects. These include automatic
retries of interrupted work, replaying approvals, implicit worktree creation,
scanning arbitrary files, deleting vendor history, propagating renames to vendor sessions, sharing Kernel tools and
writing native memory. Each changes ownership or requires explicit consent.

On an adapter upgrade, record the negotiated version, advertised options and
observable result for each changed cell. Keep credentials, transcripts and run
logs out of this document.

[baseline]: https://github.com/apilots/talos/commit/7976abc79d3579f13ba72aad878bff1346cfe943
[agy-fix]: https://github.com/apilots/talos/pull/287
[review]: https://github.com/apilots/talos/pull/285
[connection]: ../../talos-rs/crates/agent/provider-acp/src/connection.rs
[permissions]: ../../talos-rs/crates/agent/provider-acp/src/permissions.rs
[catalog]: ../../talos-rs/crates/agent/provider-acp/src/configuration.rs
[turn]: ../../talos-rs/crates/agent/provider-acp/src/session/turn.rs
[interaction]: ../../talos-rs/crates/agent/provider-acp/src/interaction.rs
[input]: ../../talos-rs/crates/agent/provider-acp/src/prompt/input.rs
[prompt]: ../../talos-rs/crates/agent/provider-acp/src/prompt/mod.rs
[workspace]: ../../talos-rs/crates/agent/provider-acp/src/prompt/workspace.rs
[memory]: ../../talos-rs/crates/common/prompt/src/memory.rs
[worker-tests]: ../../talos-rs/crates/app/talos-worker/src/ingress/acp_tests.rs
[memory-tests]: ../../talos-rs/crates/app/talos-worker/src/ingress/acp_replay_tests.rs
[replay-tests]: ../../talos-rs/crates/agent/provider-acp/src/prompt/workspace_tests.rs
[files]: ../../talos-rs/crates/agent/provider-acp/src/files.rs
[output]: ../../talos-rs/crates/agent/provider-acp/src/output.rs
[v1]: ../../talos-rs/crates/agent/provider-acp/src/v1.rs
[cursor]: ../../talos-rs/crates/agent/provider-acp/src/native.rs
[session]: ../../talos-rs/crates/agent/provider-acp/src/session.rs
[account]: ../../talos-rs/crates/agent/provider-acp/src/account.rs
[work]: ../../talos-rs/crates/agent/provider-acp/src/work.rs
[fork]: ../../talos-rs/crates/agent/harness/src/harness/port.rs
[factory]: ../../talos-rs/crates/app/talos-worker/src/definition_factory.rs
[picker]: ../../talos-app/web/src/features/chat/model-selection.ts
[queue]: ../../talos-app/web/src/features/chat/hooks/useChatSession.ts
[activity]: ../../talos-app/web/src/features/agents/AgentSessionActivity.tsx
[codex]: https://github.com/agentclientprotocol/codex-acp/blob/56c0e719d02c86999245c9c1a7ebff36a926ad47/src/CodexAcpServer.ts#L1048-L1077
[codex-router]: https://github.com/agentclientprotocol/codex-acp/blob/56c0e719d02c86999245c9c1a7ebff36a926ad47/src/AcpAgentRouter.ts#L263-L299
[codex-cursor]: https://github.com/agentclientprotocol/codex-acp/blob/56c0e719d02c86999245c9c1a7ebff36a926ad47/src/SessionCursors.ts#L65-L88
[codex-window]: https://github.com/agentclientprotocol/codex-acp/blob/56c0e719d02c86999245c9c1a7ebff36a926ad47/src/CodexEventHandler.ts#L1441-L1448
[codex-compact]: https://github.com/agentclientprotocol/codex-acp/blob/56c0e719d02c86999245c9c1a7ebff36a926ad47/src/CodexCommands.ts#L385-L393
[codex-input]: https://github.com/agentclientprotocol/codex-acp/blob/56c0e719d02c86999245c9c1a7ebff36a926ad47/src/AcpV2Prompt.ts#L109-L126
[claude]: https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/v2/initialize.ts#L13-L38
[claude-management]: https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/v2/agent.ts#L1005-L1040
[claude-child]: https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/v2/agent.ts#L1052-L1078
[claude-form]: https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/elicitation.ts#L190-L250
[claude-blob]: https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/blob-resources.ts#L73-L96
[claude-quota]: https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/quota-status.ts#L6-L20
[claude-compact]: https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/v2/session.ts#L760-L779
[claude-cursor]: https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/session-cursors.ts#L1-L67
[claude-tasks]: https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/v2/tasks.ts#L949-L966
[claude-effort]: https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/session-effort.ts#L172-L211
[agy]: https://antigravity.google/docs/ide/extensions/acp/
[agy-work]: https://antigravity.google/docs/ide/extensions/acp/#work-with-the-agent
[agy-sessions]: https://antigravity.google/docs/ide/extensions/acp/#sessions
[agy-mode]: https://antigravity.google/docs/ide/extensions/acp/#models-thinking-level-and-modes
[agy-changes]: https://antigravity.google/docs/changelog/?tab=cli
[pi]: https://github.com/svkozak/pi-acp/blob/0f7cafcf761949d6b9a5d2d8e9a4d90a279066f1/src/acp/agent.ts#L286-L321
[pi-steer]: https://github.com/svkozak/pi-acp/blob/0f7cafcf761949d6b9a5d2d8e9a4d90a279066f1/src/acp/agent.ts#L490-L524
[pi-load]: https://github.com/svkozak/pi-acp/blob/0f7cafcf761949d6b9a5d2d8e9a4d90a279066f1/src/acp/agent.ts#L1028-L1197
[pi-result]: https://github.com/svkozak/pi-acp/blob/0f7cafcf761949d6b9a5d2d8e9a4d90a279066f1/src/acp/agent.ts#L982-L985
[pi-compact]: https://github.com/svkozak/pi-acp/blob/0f7cafcf761949d6b9a5d2d8e9a4d90a279066f1/src/acp/agent.ts#L558-L583
[pi-usage]: https://github.com/svkozak/pi-acp/blob/0f7cafcf761949d6b9a5d2d8e9a4d90a279066f1/src/acp/session.ts#L75-L95
[pi-permission]: https://github.com/svkozak/pi-acp/blob/0f7cafcf761949d6b9a5d2d8e9a4d90a279066f1/src/acp/session.ts#L1458-L1563
[pi-prompt]: https://github.com/svkozak/pi-acp/blob/0f7cafcf761949d6b9a5d2d8e9a4d90a279066f1/src/acp/translate/prompt.ts#L21-L82
[mode-ui]: ../../talos-app/web/src/features/chat/components/ComposerPermissionModeSelect.tsx
[tc]: ../../talos-rs/crates/agent/provider-codex/src/lib.rs
[tl]: ../../talos-rs/crates/agent/provider-claude/src/lib.rs
[ta]: ../../talos-rs/crates/agent/provider-antigravity/src/lib.rs
[tp]: ../../talos-rs/crates/agent/provider-pi/src/lib.rs
[codex-blob]: https://github.com/agentclientprotocol/codex-acp/blob/56c0e719d02c86999245c9c1a7ebff36a926ad47/src/CodexAcpClient.ts#L1943-L1972
[claude-tool]: https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/tool-calls/content.ts#L169-L209
[codex-snapshot]: https://github.com/agentclientprotocol/codex-acp/blob/56c0e719d02c86999245c9c1a7ebff36a926ad47/src/CodexAcpServer.ts#L2494-L2531
[claude-window]: https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/v2/reports.ts#L410-L458
[claude-api]: https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/v2/agent.ts#L178-L193
