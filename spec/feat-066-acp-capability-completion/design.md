# ACP Capability Completion for Codex, Claude, and Agy

**Status** implemented (simulated-verified; live prompt acceptance pending) · **Baseline** [Talos #287 at 7976abc79][baseline] · 2026-12-14

[Stage 0: Reliability & Agy closure](#stage-0-reliability-safety-guards-and-agy-baseline-closure) · [Stage 1: Multi-field Form](#stage-1-talos-aligned-interactive-forms) · [Stage 2: Reasoning Isolation](#stage-2-per-model-reasoning-effort-isolation) · [Stage 3: Window & Compaction](#stage-3-context-window-occupancy-and-native-compaction) · [Stage 4: Historical Fork](#stage-4-exact-historical-fork) · [Stage 5: Steering](#stage-5-mid-turn-steering-for-agy-and-v2-hardening) · [Stage 6: Polish](#stage-6-remaining-p2-polish-and-media-verification) · [Verification](#verification-contract)

This design extends [Third-party Agent Providers through ACP](../feat-065-acp-harness/design.md)
and resolves the actionable gaps identified in [ACP capability matrix](../docs-001-acp-capability-matrix/design.md).

## Scope, alignment principle, and locked decisions

Target third-party profiles for this milestone are **Codex (`codex-acp` V2)**, **Claude (`claude-agent-acp` V2)**,
and **Agy (`agy acp` V1)**. Improvements in shared ACP handling also benefit Pi best-effort,
while Pi-private extensions such as `_session/steering` remain outside this milestone.

### Alignment principle

**Talos owns all upper-layer product semantics, Session/Harness contracts, and layered architecture.**
Third-party harnesses are adapted **inside the Agent Provider layer (`provider-acp`)** to conform
to Talos's canonical contracts—never by leaking ACP wire types or vendor-only concepts into
Gateway, Service, Proto, or Web UI. When Talos itself genuinely lacks a universal Agent Harness
capability (here, multi-field structured form input), Talos extends its own Harness contract in
Talos's own semantics, and **both Talos Kernel and third-party Providers adapt to that unified contract**.

| Stage | Canonical Talos contract aligned to | Layers touched | Upper-layer / semantic impact |
| --- | --- | --- | --- |
| Stage 0 | Existing Turn settlement, `TurnBoundary`, `ContextRevision`, work guard, title fallback | `provider-acp` only | Zero upper-layer changes |
| Stage 1A | Existing `UserActionParams::Question` + `FreeForm` | `provider-acp` only | Zero upper-layer changes |
| Stage 1B | Universal Talos `UserActionParams::Form` (`Submitted` / `Cancelled`) | Shared `UserAction` contract + **Kernel (`action/tools`, `kernel`, `provider-kernel`)** + **ACP (`provider-acp`)** + Gateway / Desktop / Web | Sole intentional Talos Harness capability extension; zero ACP wire leakage; both Kernel & ACP adapt |
| Stage 2 | Existing `ModelInfo` (`reasoning_efforts`, `ReasoningReset::Inherit`) | `provider-acp` only | Zero upper-layer changes |
| Stage 3 | Existing `ContextUsage`, `ContextCompaction`, and `/compact` (`session/compact`) | `provider-acp` + 3-file Harness/Store `Compaction` parity bugfix (matching existing `Run` contract) | Zero product semantic, proto, SDK, or Web UI changes |
| Stage 4 | Existing `AgentSession::fork` | `provider-acp` only | Zero upper-layer changes |
| Stage 5 | Existing mid-Turn `TurnInput` steering (`dynamic_input`) | `provider-acp` (+ `provider-antigravity`) only | Zero upper-layer changes |
| Stage 6 | Existing `IDENTITY.md`, Library publication, and `AgentUserContent` inputs | `provider-acp` only | Zero upper-layer or Web composer changes |

Locked product decisions:

1. **Unified target profiles**: Complete Codex, Claude, and Agy capability adaptation in one coordinated milestone.
2. **Local-only Session rename (`Policy`)**: Talos owns local Session titles and never writes renames back to vendor sessions, even where Codex or Claude expose title mutation.
3. **Talos-aligned interactive Forms**: Align compatible single-question + custom-answer requests onto Talos's existing `Question` inside `provider-acp` (Stage 1A), and extend Talos's own Harness contract with a universal multi-field `UserActionParams::Form` adapted by **both Talos Kernel and ACP Providers** (Stage 1B).
4. **Internal `/compact` translation**: Keep Talos's existing uniform `/compact` (`session/compact`) surface unchanged and translate it inside `provider-acp` (`AcpSession::compact()`) to each engine's native compaction trigger while mapping ACP compaction updates to canonical `ContextCompaction` events.

Preserved boundaries from [feat-065](../feat-065-acp-harness/design.md) and [docs-001](../docs-001-acp-capability-matrix/design.md):
no automatic retries of interrupted Turns, no cross-process approval replay, no implicit Git worktree forks,
no arbitrary Workspace scans for Library, no vendor history deletion on Clear, no Kernel tool/MCP export,
and no native memory writeback.

All changes preserve the existing ownership layering (`Gateway -> Service -> Worker ports -> Harness -> AgentProvider`)
and personal-computer-only ACP compilation gating.

## Stage 0: Reliability, safety guards, and Agy baseline closure

### 0.1 Agy quota-exhausted `end_turn` verification and mapping

A prior Agy quota-exhausted reply ended with `StopReason::EndTurn`, which [output settlement][output] treats as a completed Turn and [session completion][session] uses to advance `Binding.context` (`ContextRevision`) and record `TurnBoundary`.

- Capture and compare raw Agy V1 frames (`PromptResponse`, `SessionNotification`, error/meta fields) for a quota rejection vs a genuine completed Turn.
- If the wire payload exposes an explicit error code, status, or structured failure field (including in `_meta` or `PromptResponse`), map it in [v1.rs][v1] / [output.rs][output] to a typed failure (`TalosError`) so `session.rs` does NOT advance `ContextRevision` or record a `TurnBoundary`.
- If only assistant prose differs, record the behavior as an **Upstream** constraint in `docs-001` without heuristic string matching or automatic retries.

### 0.2 Claude process-loss shell guard regression

Preserve the existing [work tracking][work] / [session][session] guard: on adapter loss and reconnect, previously active shells missing from the fresh snapshot transition to unknown status with stop disabled; never add a second process supervisor.
Add separate simulated-process regression tests for graceful close (`with_terminal_stop_grace`) vs forced adapter termination.

### 0.3 Fallback title literal marker preservation

In [workspace.rs][workspace], `strip_workspace` already searches from the end of the user message, whereas `native_title` still uses `split_once(WORKSPACE_MARKER)` and truncates literal user text containing `<talos-workspace>`.

- Update `native_title` to strip only the trailing injected `<talos-workspace>...</talos-workspace>` framing (matching `strip_workspace` semantics) so literal markers in user input and manual titles are preserved.

### 0.4 Agy 1.5.30 baseline verification closure

Execute and record isolated real-adapter checks on `agy 1.5.30` covering:
1. Mid-stream generation cancellation followed by a clean subsequent Turn.
2. Explicit write denial (confirming no Workspace or Library file is written).
3. `auto` mode availability and enforcement during execution, plus permission mode reset.
4. Native message-level fork (live vs replay message IDs and forkable cursors).
5. V1 `elicitation` (`form`), `UsageUpdate`, `session.compaction` capability acceptance and `/compact` (`available_commands` / prompt trigger), and concurrent mid-turn prompt (steering) on `agy 1.5.30`, gating Stage 1, Stage 3, and Stage 5 Agy enablement on verified wire behavior.

## Stage 1: Talos-aligned interactive Forms

Currently [connection.rs][connection] advertises `elicitation.form` in V2 `InitializeRequest`, while [interaction.rs][interaction] rejects every schema where `properties.len() != 1` or the type is numeric/multi-select—breaking Claude's `AskUserQuestion` (which adds a custom answer field) and Codex multi-field forms, while [v1.rs][v1] has no elicitation handler. Meanwhile, Talos Kernel itself has `AskUserQuestion` (`QuestionParams`) for single-question prompts with `"Other"` free-form text, but lacks a universal multi-field form capability.

### 1.1 Provider-only alignment onto existing `Question` (Stage 1A)

Talos's existing `UserActionParams::Question` and `QuestionAnswer::{SelectedOption, FreeForm}` already model a single choice question with an optional custom text answer:

- Inside [interaction.rs][interaction], recognize single-question + custom-answer elicitation shapes (such as Claude's `AskUserQuestion` shape containing one choice field plus a companion custom-answer text field) and adapt them directly onto `UserActionParams::Question` / `QuestionAnswer` without touching upper layers.
- Keep strict validation so only exact 1-question + optional custom-answer shapes map to `Question`; multi-field forms route to Stage 1B's universal `Form` action.

### 1.2 Universal Talos multi-field `Form` contract (Stage 1B)

Preserve `UserActionParams::Question` and `QuestionAnswer` unchanged for backward compatibility. Extend Talos's canonical UserAction contract strictly in Talos's own product semantics (zero ACP wire leakage):

- [capability.rs][capability]: add `AgentUserActionKind::Form`, advertised by **both** [Kernel Provider][provider-kernel] and [AcpProvider][provider-lib] (`capabilities.user_actions`). Update [Harness input admission][harness-input] to gate `UserActionParams::Form` / `UserActionResponse::Form` on `AgentUserActionKind::Form`.
- [user_action.rs][user-action]: add `UserActionParams::Form(UserFormParams)` and `UserActionResponse::Form(UserFormResponse)`:
  - `UserFormParams`: `title: String`, `description: Option<String>`, `fields: Vec<UserFormField>` (preserving field order).
  - `UserFormField`: `name: String`, `label: String`, `description: Option<String>`, `required: bool`, `kind: UserFormFieldKind`.
  - `UserFormFieldKind`:
    - `Text { min_length: Option<u32>, max_length: Option<u32>, format: Option<UserFormTextFormat>, default: Option<String> }` (`Plain`, `Email`, `Uri`, `Date`, `DateTime`).
    - `SingleSelect { options: Vec<UserFormOption>, default: Option<String> }` (`UserFormOption { id, label, description }`).
    - `MultiSelect { options: Vec<UserFormOption>, min_items: Option<u32>, max_items: Option<u32>, default: Option<Vec<String>> }`.
    - `Boolean { default: Option<bool> }`.
    - `Number { integer: bool, minimum: Option<UserFormNumber>, maximum: Option<UserFormNumber>, default: Option<UserFormNumber> }`.
  - `UserFormResponse`: two-state Talos response **`Submitted { values: BTreeMap<String, UserFormValue> }`** and **`Cancelled`** (matching `ExternalPermissionResponse`; no ACP-specific `Declined` state in Talos's product UI/contract).
  - `UserFormValue`: `Text(String)`, `Single(String)`, `Multi(Vec<String>)`, `Boolean(bool)`, `Number(UserFormNumber)`.
  - **Numeric representation**: `UserActionParams` and `UserActionResponse` derive `PartialEq, Eq`. Represent `UserFormNumber` as a validated finite `f64` wrapper (rejecting `NaN`/infinity, normalizing `-0.0` to `0.0`, implementing `Eq`, and serializing as JSON `number`, proto `double`, and TypeScript `number`).
- **Centralized validation** (`UserActionParams::validate_response`):
  - For `Submitted { values }`: reject unknown field names, missing `required` fields, type mismatches against `UserFormFieldKind`, `Text` length or format violations, invalid `SingleSelect`/`MultiSelect` option IDs, duplicate `MultiSelect` selections, `MultiSelect` `min_items`/`max_items` violations, and out-of-range `Number` values (including non-integer values when `integer: true`).
  - `Cancelled` requires no field payload.
- **Wire, generated schemas & plumbing**:
  - Extend [execution_types.proto][execution-proto] and [codegen specs][codegen-specs] (`StructSpec` / `OneofSpec`), then regenerate Gateway `app-protocol` (`just gen-app-protocol`) and TypeScript SDK re-exports (`schema.rs`, `schema/agents.rs`, [gateway sdk][gateway-sdk], [ts-sdk types][ts-sdk-types]).
  - Update [user-action resume][user-action-resume] to mark `UserFormResponse::Cancelled` as `UserActionState::Cancelled` when the Turn ends cancelled.
  - Allow `"form"` in [Desktop IPC guard][desktop-ipc-guard] so Electron renderer submissions pass IPC validation.

### 1.3 Talos Kernel adaptation (`action/tools`, `agent/kernel`, `provider-kernel`)

Adapt Talos's own Kernel so native Talos Agents share first-class parity with third-party harnesses:

- [tools output][tools-output]: add `ToolPending::Form { params: UserFormParams }` (`ToolOutput::pending_form`), keeping `ToolPending::Question` untouched.
- Built-in multi-field form tool alongside [AskUserQuestion][ask-user-question] (registered in `action/tools/src/lib.rs` and `registry.rs`): enable Kernel models to request structured multi-field user input (`Text`, `SingleSelect`, `MultiSelect`, `Boolean`, `Number`) and receive validated `UserFormResponse` (`Submitted` / `Cancelled`) on resumption.
- [Kernel tool batch][kernel-tool-batch] and [Kernel loop][kernel-loop]: project `ToolPending::Form` into `UserActionParams::Form` and pass `UserActionResponse::Form` through `user_action_responses` when resuming the waiting tool call.
- [Kernel Provider][provider-kernel]: advertise `AgentUserActionKind::Form` in `capabilities.user_actions`.

### 1.4 ACP V2 and V1 form mapping (`provider-acp`)

All ACP protocol quirks remain strictly encapsulated inside `provider-acp` ([interaction.rs][interaction] / `interaction/form.rs`, `connection/`, and [v1.rs][v1]):

- Generalize `Interaction::Form` to carry `UserFormParams` and `FormResponder::{V2(v2::Responder<v2::schema::CreateElicitationResponse>), V1(v1::Responder<v1::schema::CreateElicitationResponse>)}`, mirroring `PermissionResponder`.
- Map all five ACP `ElicitationPropertySchema` variants (`String`, `Number`, `Integer`, `Boolean`, `Array(MultiSelectPropertySchema)` — identical in `agent-client-protocol-schema` V1 and V2) into `UserFormField`, honoring `form.requested_schema.required` and field order (`IndexMap` in V2, `BTreeMap` in V1). Map `StringFormat::Other(_)` to `UserFormTextFormat::Plain` per ACP annotation guidance, and validate/clamp ACP `u64` `min_items`/`max_items` to Talos `u32` (rejecting unsupported/out-of-range bounds).
- Validate incoming schemas before publishing a pending action: reject non-Form modes (`ElicitationMode::Url` / unknown), empty field lists, empty/duplicate option IDs, `MultiSelectItems::Other`, `ElicitationPropertySchema::Other`, or unsatisfiable constraints by returning JSON-RPC `invalid_params` immediately without suspending the Turn.
- Map `UserFormResponse::Submitted { values }` -> `ElicitationAction::Accept` (with typed `ElicitationContentValue` entries `String`, `StringArray`, `Boolean`, `Integer`, `Number`) and `UserFormResponse::Cancelled` -> `ElicitationAction::Cancel`.
- In [v1.rs][v1], advertise `elicitation.form` in `InitializeRequest` and register the V1 `CreateElicitationRequest` handler when enabled by Stage 0 verification (verified against `agy 1.5.30` and `pi-acp`).

### 1.5 Web UI form rendering

In `talos-app/web/src/features/chat/`:
- Add `FormPanel.tsx` under `components/user-action/` (keeping component files within the 200-line repository limit; split field renderers into focused subcomponents if needed) and dispatch `action.params.type === "form"` in [UserActionPanel.tsx][user-action-panel].
- Update exhaustive `action.params.type` switches in [stream-events.ts][stream-events] (`userActionToolName` and `userActionPrompt`).
- Render ordered fields for Text, SingleSelect, MultiSelect, Boolean, and Number with inline required/range validation, **Submit** (`submitted`) and **Cancel** (`cancelled`) actions, plus Timeline finished-state rendering.

## Stage 2: Per-model reasoning effort isolation

This stage is **100% inside `provider-acp`** ([configuration.rs][configuration]), projecting ACP `thought_level` onto Talos's existing `ModelInfo` (`reasoning_efforts`, `default_reasoning_effort`, `ReasoningReset::Inherit`) with zero upper-layer or Web semantic changes.

Currently `models()` broadcasts the active model's `thought_level` choices, `current` value, and `ReasoningReset` to every `ModelInfo` returned by `model/list`.

- Identify the currently active model ID from the `model` `SessionConfigOption` (`AgentConfigValue::Id`).
- Maintain an in-process bounded cache (keyed by launch configuration, Provider, Workspace, and model ID) of observed `thought_level` capabilities per model. Update this cache at the `AcpProvider` / `AcpSession` boundary where launch/provider/workspace scope is known (after `set_option` and when `model_catalog` inspects an active `NativeSession`'s `config_options`), rather than inside the scope-unaware `connection` route callback.
- In `models()`:
  - Attach the observed `reasoning_efforts`, `default_reasoning_effort`, and `reasoning_reset` (`Off` / `Inherit` / `Required`) **only** to the active model and models with cached observations.
  - For any other model whose `thought_level` choices have not yet been observed, report `reasoning: false`, empty `reasoning_efforts`, `default_reasoning_effort: None`, and `reasoning_reset: Some(ReasoningReset::Inherit)` so switching models in the picker defaults to inheriting the target model's native effort instead of passing an invalid choice from the previous model.
- Keep `configuration::apply()` pre-prompt validation intact: `apply()` sets `model` first, receives updated `config_options` from the adapter, and validates `reasoning_effort` against the target model's live `thought_level` options. Because idle `session/patch` updates do not eagerly invoke `set_option` on the native session, an unobserved target model remains in inherit mode until the next Turn executes `apply()`, after which the catalog refreshes with that model's observed effort choices.
- Run Web regression checks on the existing `model-selection` and `ModelPickerOverview` behavior without changing Web semantics.

## Stage 3: Context-window occupancy and native compaction

### 3.1 Context-window occupancy (`UsageUpdate` -> `ContextUsage`)

ACP 1.25.0 defines `SessionUpdate::UsageUpdate` in both V1 (`used: u64`, `size: u64`) and V2 (patch fields `used: MaybeUndefined<Option<u64>>`, `size: MaybeUndefined<Option<u64>>`), distinct from per-Turn `TokenUsage`.

- In [v1.rs][v1], map V1 `api::SessionUpdate::UsageUpdate` to V2 `schema::SessionUpdate::UsageUpdate`.
- Maintain a shared `LiveSession::observe_update` path (invoked across [TurnOutput][output], `AcpSession::compact()`, and `LiveSession::discard()` / idle drains) so `UsageUpdate` and `AvailableCommandsUpdate` arriving during idle drains are never dropped. Respect V2 `MaybeUndefined` patch vs clear semantics.
- On Turn metrics emission (`Idle`) and Compaction completion, populate `AgentRunMetrics.context` via `talos_types::ContextUsage::new(used, size, size, measured_at)` (saturating/clamping `u64` -> `u32` safely and omitting `context` when `size == 0` or `used`/`size` is missing).
- Never derive context-window occupancy from cumulative Turn token counters. Existing product contracts (`SessionInfo.usage.context` and [ComposerContextUsageIndicator.tsx][context-indicator]) render the reported occupancy automatically with no new RPC or UI changes.

### 3.2 Native compaction (`CompactionUpdate` + `/compact` via `AcpSession::compact()`)

Talos already owns `/compact` uniformly (`session/compact` -> `Harness::compact_session` -> `AgentSession::compact`) and canonical `AgentMessageBlockContent::ContextCompaction` / `AgentMessageBlockDeltaContent::ContextCompaction` events. **No proto, SDK, `AgentSessionCapabilities`, or Web composer changes are added**; unsupported ACP engines simply fail `AcpSession::compact()` with a typed `InvalidRequest` (just as unsupported `fork()` fails cleanly).

1. **Event mapping (passive & active inside `provider-acp`)**:
   - Map V2 `SessionUpdate::CompactionUpdate` and `SessionUpdate::CompactionSummaryChunk` (and V1 `CompactionUpdate` / `CompactionSummaryChunk` in [v1.rs][v1], noting V1 `CompactionUpdate.status` is a required `CompactionStatus` rather than `MaybeUndefined`) in [output.rs][output] / `output/compaction.rs` into canonical `ContextCompaction` start/delta/completion updates matching `provider-kernel` (`start_message(Agent)` -> `start_block` -> `append_block_delta` -> `complete_block` -> `complete_message`).
   - Emit `ContextCompactionTrigger::UserRequested` during `AcpSession::compact()` and an automatic trigger (e.g., `ThresholdExceeded`) during `TurnOutput::update()` so Talos's existing Timeline and command UI distinguish user-requested `/compact` from engine-initiated auto-compaction.
   - In [v1.rs][v1], advertise `session.compaction` (`CompactionCapabilities::new()`) in `InitializeRequest` when verified by Stage 0 so V1 agents are permitted to emit `CompactionUpdate` / `CompactionSummaryChunk`.
2. **Command discovery (`provider-acp` internal)**:
   - Capture `available_commands: Vec<AvailableCommand>` from V2 `NewSessionResponse`, `ResumeSessionResponse`, `ForkSessionResponse`, advisory `SessionOptionsResponse`, and `SessionUpdate::AvailableCommandsUpdate` (both V1 and V2, noting V1 session responses do not carry `available_commands` and rely on `AvailableCommandsUpdate`).
3. **Internal `/compact` translation in `AcpSession::compact()`** ([session.rs][session] / `session/compact.rs`):
   - Set `context_compaction: true` in [AcpProvider][provider-lib] `AgentCapabilities` so Harness routes `compact_session` calls to `AcpSession::compact()`.
   - Inside `AcpSession::compact(params)`:
     - Reject profiles that do not support explicit compaction first (based on vendor profile capability and, once attached, live `available_commands`), returning `ErrorCode::InvalidRequest` ("This ACP Agent does not support explicit context compaction") — **never** send `"/compact"` as plain chat input to an engine that did not advertise it.
     - If the profile supports compaction and no native `Binding` exists on disk yet, emit a complete `ContextCompaction` message/block lifecycle with `ContextCompactionTrigger::UserRequested` and `ContextCompactionOutcome::NoChanges` and return `Ok(SessionCompactionResult::default())` without creating an empty vendor session.
     - Acquire the `live` mutex, confirm `PromptState::Idle` (`require_idle_prompt()`), resume the existing native session if detached, and verify live `available_commands` advertises compaction.
     - Dispatch the native `/compact` prompt (`"/compact"`) **without** appending `<talos-workspace>` instructions or `MEMORY.md`, **without** updating `Binding.context` (`ContextRevision`), and **without** recording a `TurnBoundary` (`native.rs` already clears `TurnBoundary::last` on `CompactionUpdate`).
     - Forward `CompactionUpdate` / `CompactionSummaryChunk` / `UsageUpdate` (and assistant summary fallback if the adapter emits summary text without `CompactionUpdate` during an admitted `/compact`) through `params.events`, honor `params.control.cancellation()` via `cancel_active_work()` + idle drain, and return `SessionCompactionResult { usage }` with updated `ContextUsage` metrics.
   - Codex (`codex-acp`) and Claude (`claude-agent-acp`) support native `/compact`; Agy (`agy 1.5.30`) is wired conditionally on Stage 0 verification (returning `InvalidRequest` cleanly if unsupported).
4. **Harness/Store parity bugfixes (aligning `Compaction` with Talos's existing `Run` contract)**:
   - [orchestration settlement][settlement]: apply `metrics.context` on `Compaction` settlement as well as normal Turns (do not drop `metrics.context` when `normal_turn == false`), so `SessionInfo.usage.context` updates after `/compact` identically to a completed Turn.
   - [agent store execution][agent-store-exec]: omit empty `model_ref.id` (`None`) on `AgentExecutionCommand::Compaction` (`execution_model`), matching `Run` so Worker->Service protobuf decoding never rejects an inherited default model ID (`""`).
   - [turn completion][turn-completion]: allow `record_worker_compaction_usage` to skip profile attribution (`Ok(())`) when `fact.execution_model` is `None`, matching `record_profile_turn_usage`.

## Stage 4: Exact historical Fork

This stage is **100% inside `provider-acp`** ([native.rs][native]), aligning ACP to Talos's existing `AgentSession::fork`.

Currently `fork_cursor()` only accepts `CursorAnchor::AgentMessage { message_id: M, position: After }`, whereas Codex and Claude can emit `CursorAnchor::UserMessage { message_id: U, position: Before }` on the next user turn.

- During read-only replay in `fork_cursor()`, track ordered conversation boundary events (`UserMessage` / `UserMessageChunk`, `AgentMessage` / `AgentMessageChunk`, and intervening `SessionMessage`, `SessionMessageChunk`, `AgentThought`, `AgentThoughtChunk`, `ToolCallUpdate`, `ToolCallContentChunk`, `CompactionUpdate`, `CompactionSummaryChunk`).
- Prove strict adjacency: record `next_user_after_target = Some(U)` only when `U` is the first user message encountered immediately after target assistant message `M` with **no** intervening assistant, thought, session, tool, or compaction updates. Any intervening update invalidates the adjacency witness (`None`). Collect `CursorUpdate` anchors during the pass and resolve against `next_user_after_target` after the full replay pass completes so both cursor-before-message and cursor-after-message orderings resolve deterministically.
- Accept either:
  1. `CursorAnchor::AgentMessage { message_id, position: After }` matching `M`, or
  2. `CursorAnchor::UserMessage { message_id, position: Before }` matching the proven adjacent `U` with an advertised `fork` capability.
- Retain strict failure behavior on missing, revoked, or ambiguous anchors; never fall back to the latest cursor. Verify in tests that the forked child excludes `U`.
- For Agy (V1): if Stage 0 proves live and replay message IDs match and `fork` + forkable cursors are advertised, enable and test Agy native fork through the same exact-cursor path.

## Stage 5: Mid-turn steering for Agy and V2 hardening

This stage is **100% inside `provider-acp` / `provider-antigravity`**, aligning V1 steering to Talos's existing `dynamic_input` contract.

Currently [session/turn.rs][turn] rejects every `Session::V1(_)` delivery during `execute()`.

- Add an opt-in capability flag on `AcpProvider` (e.g., `with_v1_concurrent_prompt()` in [lib.rs][provider-lib], enabled by [provider-antigravity][ta] after Stage 0 verification, kept disabled for `provider-pi`), propagated onto `Handle` / `Peer`.
- Project `dynamic_input` accurately in `Handle::capabilities()` (`v2 || v1_concurrent_prompt`) and `AcpProvider::supports_dynamic_input()`.
- In [session/turn.rs][turn] and [v1.rs][v1]:
  - Track an in-flight V1 prompt counter (`usize`) on `LiveSession` instead of transitioning to `PromptState::Idle` on the first `Incoming::V1End(_)`; only emit `StateUpdate::Idle` and complete the Turn when the counter reaches `0` (retaining terminal stop reason / error).
  - Support submitting a steering `PromptRequest` while `live.prompt == PromptState::Active` on an enabled V1 session without starting a second Talos Turn. Because V1 `PromptRequest` resolves at completion rather than immediate acceptance, accept `delivery` once the wire request is sent while `in_flight > 0` (rejecting cleanly via `delivery.reject(...)` if `in_flight == 0` / already settled) and surface wire errors as Turn failure.
  - Preserve strict prompt ordering and `ContextRevision` invariance (mid-turn steering never resends Workspace instructions or `MEMORY.md`).
  - Handle cancellation cleanly across concurrent V1 prompts (single `CancelNotification` drains all in-flight prompt completions to `Idle`).
- Add simulated V2 steering regression tests for Codex and Claude covering ordering, cancellation while steering, and the settlement-vs-input race.

## Stage 6: Remaining P2 polish and media verification

This stage is **100% inside `provider-acp`**, aligning to Talos's existing `IDENTITY.md`, Library publication, and `AgentUserContent` contracts without changing Talos's Web attachment taxonomy for a single vendor.

- **Edited `IDENTITY.md` refresh on next idle attach (Codex, Claude)**:
  - Populate `revision.instructions` in [workspace.rs][workspace] even when `supports_system_prompt()` is `true` so `Binding.context` tracks the delivered `systemPrompt` fingerprint.
  - On the next idle Turn (requiring `!self.work.lock().unwrap().has_active()` as well as idle foreground, never interrupting active foreground or background tasks), compare the current `workspace_instructions()` fingerprint against `Binding.context`. If changed, close and resume the native session with the updated `systemPrompt` before sending the new Turn.
- **Library file publication verification**:
  - Verify Disk vs Library byte-for-byte identity for one authorized foreground file addition on Codex, Claude, and Agy, confirming missing diff metadata and rejected paths are handled distinctly without directory scans.
- **Real Codex/Claude title & Agy media verification**:
  - Verify real generated titles on Codex and Claude when title inference is enabled.
  - Verify Agy image and PDF attachments with a compatible model, and verify Agy audio/video wire compatibility in [input.rs][input] against Talos's existing attachment inputs (without modifying Talos's product-level Web composer attachment categories for a single vendor).

## Verification contract

1. **Automated unit & integration suite (simulated adapters first)**:
   - `just test -p talos-types -p agent-protocol -p talos-tools -p talos-agent -p talos-agent-kernel -p talos-agent-provider-kernel -p talos-agent-store -p talos-agent-provider-acp -p talos-worker -p talos-orchestration-store -p talos-service`
   - `just gen-app-protocol` (Stage 1B only, with updated schema/TS artifacts committed)
   - `pnpm --dir talos-app check:repo` and `pnpm --dir talos-app --filter talos-web test -- user-action model-selection`
   - `python3 scripts/check_product_dependencies.py` confirming Cloud builds exclude `talos-agent-provider-acp` and the ACP SDK
   - `python3 scripts/check_changed_files.py` confirming Rust and frontend file line limits (split `connection.rs` into a `connection/` module before Stage 1/3/5 additions because it is at ~775 non-empty lines against the 800-line hard limit, and split new modules such as `interaction/form.rs`, `output/compaction.rs`, and `session/compact.rs` cleanly)
2. **Real-adapter acceptance (isolated `TALOS_HOME`)**:
   - **Completed (unprompted, zero model calls)**: Probed `/Users/xujiang/.local/bin/agy` (`agy 1.5.30`) in an isolated `TALOS_HOME`, confirming V1 `InitializeResponse` (`protocolVersion: 1`, `sessionCapabilities` with `resume`/`close`/`load`/`list`/`additionalDirectories`/`fork`), acceptance of `clientCapabilities.elicitation.form` and `clientCapabilities.session.compaction`, and immediate `session/new` `available_commands_update` (including `compact`) and `usage_update` (`used: 0, size: 1048576`).
   - **Pending (not run in this milestone to avoid external/paid LLM calls)**: Pre-authenticated prompt-based acceptance checks against `codex-acp 2.14.1`, `claude-agent-acp 0.117.1`, `agy 1.5.30`, and live Kernel `AskUserFormTool` model turns.

## Implementation & verification summary

- **Module structure**: `connection/` (`mod.rs`, `handle.rs`, `routing.rs`, `v2.rs`), `configuration/` (`mod.rs`, `reasoning.rs`), `interaction/` (`mod.rs`, `form.rs`, `question.rs`, `v1_form.rs`), `output/compaction.rs`, `session/compact.rs`, `v1.rs`, Kernel `ask_user_form.rs`, and Web `FormPanel.tsx` / `FormFieldControl.tsx` / `formValidation.ts`.
- **Simulated & unit coverage**: `provider-acp` unit tests (`form_tests.rs`, `v1_tests.rs`, `compact_tests.rs`, `output_tests.rs`, `work_tests.rs`, `native_tests.rs`, `configuration_tests.rs`, `files_tests.rs`, `workspace_tests.rs`) and `talos-worker` simulated-process E2E tests (`acp_capability_tests.rs` using `tests/fixtures/agent.py` and `tests/fixtures/agy.py`), plus `talos-types`, `agent-protocol`, `talos-tools`, `talos-agent-kernel`, `talos-agent-provider-kernel`, `talos-agent-store`, `talos-store`, `talos-service`, `talos-desktop`, and `talos-web` suites.

[baseline]: https://github.com/apilots/talos/commit/7976abc79d3579f13ba72aad878bff1346cfe943
[provider-lib]: ../../talos-rs/crates/agent/provider-acp/src/lib.rs
[connection]: ../../talos-rs/crates/agent/provider-acp/src/connection/mod.rs
[v1]: ../../talos-rs/crates/agent/provider-acp/src/v1.rs
[session]: ../../talos-rs/crates/agent/provider-acp/src/session.rs
[turn]: ../../talos-rs/crates/agent/provider-acp/src/session/turn.rs
[configuration]: ../../talos-rs/crates/agent/provider-acp/src/configuration/mod.rs
[interaction]: ../../talos-rs/crates/agent/provider-acp/src/interaction/mod.rs
[output]: ../../talos-rs/crates/agent/provider-acp/src/output.rs
[native]: ../../talos-rs/crates/agent/provider-acp/src/native.rs
[work]: ../../talos-rs/crates/agent/provider-acp/src/work.rs
[workspace]: ../../talos-rs/crates/agent/provider-acp/src/prompt/workspace.rs
[input]: ../../talos-rs/crates/agent/provider-acp/src/prompt/input.rs
[ta]: ../../talos-rs/crates/agent/provider-antigravity/src/lib.rs
[tools-output]: ../../talos-rs/crates/action/tools/src/output.rs
[ask-user-question]: ../../talos-rs/crates/action/tools/src/tools/ask_user_question.rs
[kernel-tool-batch]: ../../talos-rs/crates/agent/kernel/src/general_turn/tool_batch.rs
[kernel-loop]: ../../talos-rs/crates/agent/kernel/src/general_turn/loop_run.rs
[provider-kernel]: ../../talos-rs/crates/agent/provider-kernel/src/provider.rs
[capability]: ../../talos-rs/crates/common/agent-protocol/src/capability.rs
[user-action]: ../../talos-rs/crates/common/types/src/user_action.rs
[execution-proto]: ../../talos-rs/crates/common/agent-pb/proto/common/execution_types.proto
[codegen-specs]: ../../talos-rs/crates/common/agent-protocol/codegen/specs.rs
[gateway-sdk]: ../../talos-rs/crates/gateway/sdk/src/lib.rs
[user-action-resume]: ../../talos-rs/crates/orchestration/service/src/turn/user_action_resume.rs
[settlement]: ../../talos-rs/crates/orchestration/store/src/session/agent_execution/settlement.rs
[agent-store-exec]: ../../talos-rs/crates/agent/store/src/execution/mod.rs
[turn-completion]: ../../talos-rs/crates/orchestration/service/src/turn/service/completion.rs
[harness-input]: ../../talos-rs/crates/agent/harness/src/invocation/input.rs
[ts-sdk-types]: ../../talos-app/ts-sdk/packages/core/src/types.ts
[desktop-ipc-guard]: ../../talos-app/desktop/src/ipc-guard.ts
[stream-events]: ../../talos-app/web/src/features/chat/stream-events.ts
[user-action-panel]: ../../talos-app/web/src/features/chat/components/user-action/UserActionPanel.tsx
[context-indicator]: ../../talos-app/web/src/features/chat/components/ComposerContextUsageIndicator.tsx
