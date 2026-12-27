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
| Agy | [Antigravity CLI 1.5.30][agy] | V1 | Hydrogen Low. [#285][review] covered an approved write. [#287][agy-fix] verified discovery, two Turns across restart and history. `feat-066` added an unprompted V1 probe (zero prompts) and simulated `agy.py` E2E checks. |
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

## What shipped in feat-066 (simulated + unprompted probe baseline)

All Stage 0–6 implementation work in [Completion design](../feat-066-acp-capability-completion/design.md) is implemented and verified with unit tests and simulated V1/V2 adapter processes ([capability E2E tests][acp-cap-tests], [V1 bridge tests][v1-tests]), plus an unprompted `agy 1.5.30` V1 probe in an isolated `TALOS_HOME` (zero model calls). **Unrun in this milestone:** pre-authenticated prompt-based real-adapter acceptance runs against `codex-acp 2.14.1`, `claude-agent-acp 0.117.1`, `agy 1.5.30`, and live Kernel `AskUserForm` turns.

| Area | Implemented & verified path | Unprompted probe / remaining live check |
| --- | --- | --- |
| Reliability & titles | `native_title` delegates to `strip_workspace` (`workspace_tests.rs`). `work_tests.rs` separates graceful close (`with_terminal_stop_grace`) vs forced loss. `v1::end` maps only structured `StopReason` (`v1_tests.rs`), without prose matching or retries. | Live `agy 1.5.30` quota `end_turn` raw-frame capture, mid-stream stop, write denial, and `auto` enforcement remain unrun (no prompts sent). |
| Interactive Forms | Stage 1A maps 1-question + custom-answer onto `UserActionParams::Question` (`interaction/question.rs`). Stage 1B adds universal `UserActionParams::Form` (`Submitted`/`Cancelled`, 5 field kinds, `UserFormNumber`, `u32` bounds) across Kernel (`AskUserFormTool`, `agent/kernel`, `provider-kernel`), Gateway/Desktop/Web (`FormPanel`), and ACP V2 + V1 (`interaction/form.rs`, `interaction/v1_form.rs`). | Unprompted `agy 1.5.30` probe accepted `clientCapabilities.elicitation.form: {}` without error. Live prompt-triggered forms on Codex, Claude, Agy, and Kernel remain unrun. |
| Reasoning effort | `configuration/reasoning.rs` isolates `thought_level` to the active model and a scoped bounded cache updated at `model_catalog` and `set_option`/`apply`; unobserved models emit `ReasoningReset::Inherit`. | Simulated multi-model E2E verified (`acp_capability_tests.rs`); live real-adapter model switching remains unrun. |
| Context & `/compact` | `UsageUpdate` (`TurnOutput`, `compact()`, `discard()`), `CompactionUpdate`/`CompactionSummaryChunk`, `available_commands`, `AcpSession::compact()` (`session/compact.rs`), and 3-file Harness/Store `Compaction` parity (`settlement.rs`, `agent/store`, `completion.rs`). `supports_compaction()` enabled on Codex, Claude, and Agy; Pi disabled (`InvalidRequest`). | Unprompted `agy 1.5.30` probe accepted `clientCapabilities.session.compaction: {}` and emitted `available_commands_update` (including `compact`) plus `usage_update` (`used: 0, size: 1048576`) on `session/new`. Live `/compact` prompt execution remains unrun. |
| Historical Fork & Steering | `ForkCursorResolver` (`native.rs`, `native_tests.rs`) proves strict `AgentMessage(M)` → `UserMessage(U, Before)` adjacency. `AcpProvider::with_v1_concurrent_prompt()` (enabled on Agy, disabled on Pi) adds `v1_in_flight` concurrent steering; V2 `awaiting_steer_echo` race fixed (`acp_capability_tests.rs`). | Unprompted `agy 1.5.30` probe advertised `sessionCapabilities.fork`. Live Codex/Claude/Agy historical fork and live Agy V1 steering remain unrun. |
| Identity, Library & Media | `workspace::instructions_changed` tracks `systemPrompt` fingerprint and `session.rs` closes/resumes on idle Turn when `!work.has_active()`. `files_tests.rs` verifies Disk vs Library byte identity, missing diff metadata, and rejected paths. | Live Codex/Claude generated titles, real-adapter Library publication, and live Agy image/PDF/audio/video model execution remain unrun. |

## Configuration and permissions

| Talos action | Codex | Claude | Agy | Pi | Constraint |
| --- | :---: | :---: | :---: | :---: | --- |
| Create, edit, disable or delete an Agent | ✓ | ✓ | ✓ | ✓ | **Policy** · Bind the Provider at creation. Deleting a definition does not erase vendor history. |
| Isolate each Agent Workspace and bind a project cwd | ✓ | ✓ | ✓ | ✓ | **Policy** · Each Agent has a separate directory. Only eligible ordinary Sessions take a project cwd. Directory isolation alone does not sandbox tools. |
| Save Provider defaults on a Worker | ✓ | ✓ | ✓ | ✓ | Settings writes `agent.providers` via configuration management. Only supported overrides apply. |
| Choose a model before the first Turn | ◐ | ✓ | ✓ | ✓ | Codex options can be disabled. Agy and Pi probe an unprompted Session when `session/options` is absent and close is supported. Agy returned eight models before creation, before the first Turn and after restart. |
| Switch an advertised model in a Session | ✓ | ✓ | ✓ | ✓ | [Agy][agy-mode] confirmed the switch from Neon to Hydrogen before the prompt. An empty model ID inherits the native choice. |
| Select reasoning effort | ✓ | ✓ | ✓ | ✓ | Implemented & simulated-verified: `configuration/reasoning.rs` isolates `thought_level` per active/cached model and defaults unobserved models to `ReasoningReset::Inherit` while keeping `apply()` validation. **Verify** · Live multi-model prompt switches unrun. |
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
| Steer a running Turn | ◐ | ◐ | ◐ | ✗ | **Talos** · V2 steering and race-to-idle hardened (`acp_capability_tests.rs`). V1 concurrent steering implemented behind `with_v1_concurrent_prompt()` for Agy and simulated-verified; live `agy 1.5.30` concurrent prompt unverified. `provider-pi` keeps V1 concurrent prompts disabled (`_session/steering` deferred). |
| Accept, deny or cancel a live permission request | ✓ | ✓ | ◐ | ◐ | Agy completed a write after one-time approval. **Verify** · Explicit denial. **Upstream** · [Pi extensions][pi-permission] may ask. Ordinary Pi writes need not ask. |
| Continue a pending approval across process loss | ✗ | ✗ | ✗ | ✗ | **Upstream** · The original responder is connection-bound. **Policy** · Reject a stale reply. A journal entry cannot grant permission. |
| Answer a native question with a form | ✓ | ✓ | ◐ | ✗ | Stage 1A maps 1-question + custom-answer shapes onto `Question`; Stage 1B maps multi-field schemas onto universal `UserActionParams::Form` (`Submitted`/`Cancelled`) in V2 and V1 (`interaction/form.rs`, `interaction/v1_form.rs`). Unprompted `agy 1.5.30` probe accepted `elicitation.form`; live prompt-triggered elicitation unrun. Pi confirmations use permission requests. |
| Execute Talos dynamic tools or select a Kernel Skill | ✗ | ✗ | ✗ | ✗ | **Policy** · Native tools and slash commands run in the adapter. Kernel tool registration and Skill selection are separate. |
| Supply Talos-managed MCP servers to a native Session | ✗ | ✗ | ✗ | ✗ | **Policy** · Talos does not export its tool registry or MCP configuration. Native MCP support alone does not establish authorization. |

Single-question + custom-answer shapes now adapt onto `Question` (Stage 1A), while multi-field schemas and non-custom 2-field forms adapt onto Talos's universal `UserActionParams::Form` (Stage 1B) with parity in Talos Kernel (`AskUserFormTool`). URL-mode and `Other` schema extensions are rejected with JSON-RPC `invalid_params`.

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
| Suggest a Talos title | ✓ | ✓ | ✓ | ✓ | Pi uses committed user text. Other Providers accept native suggestions or fall back to visible input. Manual titles take precedence. |
| Preserve literal Workspace markers in fallback titles | ✓ | ✓ | ✓ | ✓ | `native_title` now delegates to `strip_workspace`, stripping only trailing injected framing (`workspace_tests.rs`). |
| Propagate a rename back to the vendor | ✗ | ✗ | ✗ | ✗ | **Policy** · Talos owns local Session titles and does not mutate vendor-side titles, even where [Codex][codex-router] or [Claude][claude-management] expose title mutation. |
| Close a native attachment or clear the Talos binding | ✓ | ✓ | ✓ | ✓ | [Close and Clear][session] have separate scopes. Clear removes Talos binding data. |
| Delete vendor history on Talos Clear | ✗ | ✗ | ✗ | ✗ | **Policy** · Codex, Claude and Pi offer deletion. Talos does not issue it. Agy did not advertise it. |
| Fork at an exact completed Turn | ◐ | ◐ | ? | ✗ | **Talos** · `ForkCursorResolver` now accepts both `AgentMessage(M, After)` and strictly adjacent `UserMessage(U, Before)` anchors (`native_tests.rs`). **Verify** · Live Codex/Claude historical fork and `agy 1.5.30` replay ID/cursor compatibility remain unrun without prompts (`agy 1.5.30` advertised `sessionCapabilities.fork` unprompted). **Upstream** · Pi has no fork. |
| Fork a Worker-managed Git worktree | ✗ | ✗ | ✗ | ✗ | **Policy** · The [Harness][fork] rejects new native forks before publication. A child has no independent checkout binding. |
| List background work, preview output and stop one item | ◐ | ◐ | ✗ | ✗ | **Talos** · [Activity][activity] uses V2 snapshots. Stop requires the current kind, ID and cancel capability. **Upstream** · Codex terminal cancellation does not imply arbitrary tool cancellation. **Upstream** · Neither V1 profile here supplies the V2 work snapshot. **Talos** · The V1 bridge only cancels the foreground prompt. |
| Recover background control after reconnect | ◐ | ◐ | ✗ | ✗ | **Upstream** · Only a re-reported item can be controlled. [Codex resume][codex-snapshot] can report a fresh snapshot. **Talos** · No V1 work mapping. See process-loss case below. |
| Observe native child Sessions | ◐ | ◐ | ✗ | ✗ | **Talos** · [V2 parent work items][work] can show child state. No independent child event stream, history or approval routing. **Upstream** · [Claude restricts child operations][claude-child]. |
| Schedule native children as Talos Agents | ✗ | ✗ | ✗ | ✗ | **Policy** · Native child IDs do not identify registered Talos Agents or grant cross-Worker authority. |

**Fork.** [Codex][codex-cursor] and [Claude][claude-cursor] can emit a cursor
*before* the next user message. [Talos][cursor] now accepts either an `After`
cursor on the target assistant message or a strictly adjacent `Before` cursor on
the immediate next user message (invalidated by any intervening update). Never
silently fork at the latest point. Cancelled or overflowing
replay reserves the native ID through setup and any supported close. An unconfirmed
close blocks only that ID until disconnect.

**Process loss.** [Claude 0.117.1 can resume without reporting a surviving shell][review].
[Native snapshots][claude-tasks] and [Talos work state][work] cannot recover a missing
handle. A warm Worker shows previously active missing items as unknown and disables
stop (`work_tests.rs` verifies graceful `with_terminal_stop_grace` close vs forced loss). A cold Worker has only the new snapshot. Graceful terminal cancellation
does not guarantee cleanup after a forced exit.

## Usage, context and memory

| Talos action | Codex | Claude | Agy | Pi | Constraint |
| --- | :---: | :---: | :---: | :---: | --- |
| Read authentication status | ✓ | ✓ | ✗ | ✗ | **Upstream** · Neither V1 profile advertises standard `auth/status`. Agy logout is a separate capability. |
| Read quota | ◐ | ◐ | ✗ | ✗ | [Account projection][account] depends on reported pools. [Claude values][claude-quota] can be absent or stale. No V1 quota mapping. |
| Record per-Turn token counts | ◐ | ◐ | ◐ | ✗ | [Settlement][output] reads optional idle usage or V1 prompt usage. Agy reported usage for a completed write and omitted it on a quota response. **Upstream** · [Pi][pi-result] returns only a stop reason. |
| Display native context-window occupancy | ✓ | ✓ | ✓ | ✓ | V1 and V2 `UsageUpdate` events map into `ContextUsage` across `TurnOutput`, `compact()`, and `discard()` drains (simulated-verified; `agy 1.5.30` emitted `usage_update` on `session/new` unprompted; live Turn updates unrun). |
| Request compaction through Talos | ✓ | ✓ | ◐ | ✗ | Implemented & simulated-verified via `AcpSession::compact()` + `CompactionUpdate` + 3-file Harness/Store parity. Codex, Claude, and Agy enable `supports_compaction()`; `agy 1.5.30` accepted `session.compaction` and advertised `compact` unprompted, while live prompt `/compact` remains unrun. Pi returns `InvalidRequest`. |
| Supply Workspace identity and read Memory | ✓ | ✓ | ✓ | ✓ | [Prompt assembly][prompt] keeps the Agent Workspace independent of the optional project cwd. |
| Deliver stable instructions as native `systemPrompt` | ✓ | ✓ | ✗ | ✗ | **Upstream** · The tested Codex and Claude profiles advertise the field. The Agy and Pi profiles use a marked fallback. Both SDK paths check the capability at runtime. |
| Send only changed Memory | ✓ | ✓ | ✓ | ✓ | [Workspace projection][workspace] uses the [Kernel memory renderer][memory]. Only successful foreground completion advances the saved revision. |
| Refresh edited identity on an already attached Session | ✓ | ✓ | ✓ | ✓ | `workspace::instructions_changed` tracks `revision.instructions` even when `supports_system_prompt()` is `true`, and `session.rs` closes/resumes on the next idle Turn when `!work.has_active()` (simulated-verified). |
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
| P0 | Agy | **Verify** · `v1::end` maps only structured `StopReason` without prose matching (`v1_tests.rs`). **Upstream/Verify** · Live `agy 1.5.30` quota `end_turn` raw-frame capture remains unrun. | Capture and compare a live quota response vs a real completion on `agy 1.5.30` (isolated `TALOS_HOME`). If an explicit structured failure field exists, map it; otherwise leave as Upstream. |
| P0 | Claude | **Implemented (simulated)** · `work_tests.rs` verifies graceful close (`with_terminal_stop_grace`) vs forced adapter loss leaving missing shells unknown with stop disabled. | Re-confirm against live `claude-agent-acp 0.117.1` process loss in an isolated acceptance run. |
| P0 | Agy | **Implemented (code + unprompted probe)** · `native_title` literal-tag fix verified (`workspace_tests.rs`). Unprompted `agy 1.5.30` probe confirmed `elicitation.form`, `session.compaction`, `compact`, `usage_update`, and `fork` capability (`#5`). **Verify** · Prompt-based Agy checks remain unrun. | Run isolated live prompt checks on `agy 1.5.30`: mid-stream stop + next Turn, denied write, `auto` enforcement + reset, live fork IDs, live elicitation, live `/compact`, and live steering. |
| P1 | Claude, Codex, Agy | **Implemented (simulated)** · Stage 1A (`Question` + custom) and Stage 1B universal `UserActionParams::Form` (`Submitted`/`Cancelled`) verified across Kernel, Gateway/Desktop/Web, and V1/V2 simulated ACP (`acp_capability_tests.rs`, `form_tests.rs`, `v1_tests.rs`). | Run live prompt acceptance for Claude `AskUserQuestion`, Codex multi-field form, Agy V1 form, and Kernel `AskUserFormTool`. |
| P1 | All | **Implemented (simulated)** · Per-model `thought_level` isolation and scoped cache verified (`configuration_tests.rs`, `acp_capability_tests.rs`). | Verify live multi-model switching on Codex, Claude, and Agy (`Neon`/`Hydrogen`). |
| P1 | Codex, Claude, Agy | **Implemented (simulated)** · `UsageUpdate`, `CompactionUpdate`, `AcpSession::compact()`, and 3-file Harness/Store `Compaction` parity verified (`compact_tests.rs`, `output_tests.rs`, `acp_capability_tests.rs`). | Verify live `UsageUpdate` and `/compact` on `codex-acp 2.14.1`, `claude-agent-acp 0.117.1`, and `agy 1.5.30`. |
| P1 | Codex, Claude, Agy | **Implemented (simulated)** · `ForkCursorResolver` strict `After` + adjacent `Before` resolution verified (`native_tests.rs`). | Verify live historical mid-conversation fork on Codex, Claude, and Agy (verifying `agy` replay IDs/cursors). |
| P1 | Agy, Codex, Claude | **Implemented (simulated)** · V1 concurrent steering (`with_v1_concurrent_prompt()`) and V2 steering race-to-idle regressions verified (`acp_capability_tests.rs`). | Verify live mid-turn steering on `agy 1.5.30`, `codex-acp 2.14.1`, and `claude-agent-acp 0.117.1`. |
| P2 | Codex, Claude | **Implemented (simulated)** · Idle `IDENTITY.md` fingerprint check and close/resume refresh guarded by `!work.has_active()` verified (`workspace_tests.rs`, `acp_capability_tests.rs`). | Verify live edited `IDENTITY.md` refresh on Codex and Claude. |
| P2 | Codex, Claude, Agy | **Implemented (unit)** · `files_tests.rs` verifies Disk vs Library byte-for-byte identity, missing diff metadata, and rejected paths. | Verify one live authorized foreground addition per adapter against Library bytes. |
| P2 | All | **Verify** · Real Codex and Claude generated titles (unrun; isolated `#287` runs disabled inference). | Confirm live native title updates on Codex and Claude with inference enabled. |
| P2 | Agy | **Verify** · Typed `input.rs` encodes image/audio; live Agy image, PDF, audio, and video prompt execution remains unrun. | Verify image, PDF, audio, and video against Talos's existing attachment inputs with a compatible model. |
| P2 | Pi | **Deferred** · Pi private `_session/steering` extension (`provider-pi` keeps `with_v1_concurrent_prompt()` and `supports_compaction()` off). | Deferred community extension; enable only if explicitly scoped later. |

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
[connection]: ../../talos-rs/crates/agent/provider-acp/src/connection/mod.rs
[permissions]: ../../talos-rs/crates/agent/provider-acp/src/permissions.rs
[catalog]: ../../talos-rs/crates/agent/provider-acp/src/configuration/mod.rs
[turn]: ../../talos-rs/crates/agent/provider-acp/src/session/turn.rs
[interaction]: ../../talos-rs/crates/agent/provider-acp/src/interaction/mod.rs
[acp-cap-tests]: ../../talos-rs/crates/app/talos-worker/src/ingress/acp_capability_tests.rs
[v1-tests]: ../../talos-rs/crates/agent/provider-acp/src/v1_tests.rs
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
[fork]: ../../talos-rs/crates/agent/harness/src/invocation/port.rs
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
