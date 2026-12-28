# Agent Prompt Builder

**refactor-059 · Verified** · [Registry](../REGISTRY.md) · [Agent Work](../feat-067-agent-work/design.md) · [Baseline after #375](https://github.com/apilots/talos/commit/77e7f36509524699fca3e861362b889b57b86700)

## Problem and scope

Before this refactor, a single Agent turn received text from [DecisionContext](../../talos-rs/crates/orchestration/agents/src/lib.rs), [Service](../../talos-rs/crates/orchestration/service/src/agents/mod.rs), [Routine lookup](../../talos-rs/crates/orchestration/store/src/execution/automation/routines.rs) and [Harness](../../talos-rs/crates/agent/harness/src/invocation/harness.rs). A single input marker could precede a user request, a forwarded instruction or a joined result. A model can mistake a peer's interpretation for permission from the user.

Centralize the Agent-specific prompt in `talos-agents` and **maximize reusable prompt prefixes across turns**. **Callers supply typed objects. Only the builder chooses wording, section order, escaping and rendering.** The model will see new XML boundaries and explicit source labels. Preserve the underlying facts, business rules, four JSON decisions, public transcript and wire formats. This is a deliberate prompt format change. Byte equality with the old flat prompt is not an acceptance criterion.

## Object contract

Use one small [AgentPromptBuilder](../../talos-rs/crates/orchestration/agents/src/prompt.rs) with Primary and Work entry points. `AgentPromptBuilder::primary(input)` and `AgentPromptBuilder::work(input)` each take one typed object and return a ready builder. Its final `build()` produces the Provider-facing `AgentMessage` once. No caller supplies XML, formatted instructions, a serialized context or a bag of optional string fragments. Natural language belongs in domain fields such as message text and task objective.

| Entry | Inputs | Responsibility |
| --- | --- | --- |
| Primary | Existing [DecisionContext](../../talos-rs/crates/orchestration/agents/src/lib.rs), trusted source, optional active Goal or Loop, current [AgentMessage](../../talos-rs/crates/common/agent-api/src/message.rs) with ordered content | Render coordination rules, verified context, source and the current input. Derive attachment references from this message only. |
| Work | Trusted assigning Agent and revision from [AgentInputOrigin](../../talos-rs/crates/common/agent-protocol/src/run.rs), current task message | Render the execution rules, assignment source and objective for both start and steer. No Team roster, Primary decisions or unrelated history. |

Use borrowed domain values where practical. Represent alternative sources with one closed choice so a single input cannot claim both user and peer authorship. Reuse the existing typed content and result fields. Decode a stored return or review payload only at its trusted delivery boundary. Never parse arbitrary user or peer prose to discover its type. Reject malformed review envelopes and empty or invalid join arrays. Store owns branch fields. Internal deliveries can never become a direct user request.

## Ownership and call path

- **Store** retains admission, request ancestry, visibility, revision and Routine checks. Return existing typed Goal or Loop data instead of English instructions. Keep [group settlement](../../talos-rs/crates/orchestration/store/src/execution/work/commit.rs) and its durable representation unchanged.
- **Service** resolves the authorized scope, source and optional Routine. Supply these objects through the existing [Harness service wiring](../../talos-rs/crates/agent/core/src/services.rs). Pass facts to the builder without joining strings or fetching a second roster.
- **Agents** owns both templates, the region order and the only conversion of prompt data to text. Keep the static [Primary rules](../../talos-rs/crates/orchestration/agents/src/primary.txt) in one place. Keep decision parsing and authorization independent of the renderer.
- **Harness** retains the original admitted message for history, replay and idempotency. Invoke the installed renderer on the Provider copy only. Adapt the existing Primary callback to accept typed input. For [Work start and steer](../../talos-rs/crates/agent/harness/src/invocation/input.rs), install the same synchronous Work renderer through Service. Steer has no full AgentContext and needs no Primary query. Do not reconstruct one. Missing required wiring must not send an unframed private task.
- **Kernel and ACP** receive the same Agent content. Keep Provider-native instructions, restrictions, history, skills, memory, compaction and file resolution where they are. Preserve delivery, approval and replay semantics for every Session kind.

Keep [Service → Agents and Service → Harness](../feat-067-agent-work/modules.md). Harness never imports Agents. Do not serialize the builder into commands or persist a prompt projection.

[Service delivery](../../talos-rs/crates/orchestration/service/src/turns/work/dispatch.rs) carries only the current brief, trusted origin and selected files. The recipient builds its own prompt. Never forward the sending Session's prompt, transcript or private reasoning. Send enough context for a new recipient to understand the task. Follow-ups can refer to prior work in the target Session. A [Work continuation](../../talos-rs/crates/orchestration/store/src/execution/work/commit.rs) replaces the stored objective, so preserve the current goal and applicable constraints without copying the conversation.

### Kernel continuity

The [Kernel](../../talos-rs/crates/agent/kernel/src/general_turn/prepare_continuity.rs) previously copied the full input into `recent_goal` at the end of a turn. On a normal follow-up this could repeat a message already in history and reintroduce private Agent instructions. Remove the field from [SessionContinuity](../../talos-rs/crates/common/prompt/src/types.rs) for every Kernel Session. Keep tool outcomes, verified paths, pending tasks and failure guidance. Ignore the retired field when reading older records. No log rewrite is required.

User and Agent messages follow the same ordered [Session history](../../talos-rs/crates/agent/provider-kernel/src/history.rs) path. Preserve intentional repeats and use existing message identities for retries. When context is limited, rely on the existing window, compaction and summaries. The model may lose verbatim wording after truncation. The [prompt assembler](../../talos-rs/crates/common/prompt/src/assembler.rs) never restores a second copy outside that policy. This change leaves Goal and Loop automation intact.

## Prefix reuse

Follow the [Kernel region order](../../talos-rs/crates/common/prompt/src/regions.rs). Render from least to most variable. Each template has a byte-stable prefix shared across Agents, Teams and turns for that template version.

| Order | Primary | Work |
| --- | --- | --- |
| 1. Static prefix | Generic identity, coordination rules, decision schema and fixed examples | Execution rules and deliverable instructions shared by start and steer |
| 2. Scoped context | Current Agent ID and authorized peer roster | None |
| 3. Turn context | Recent Work, optional Routine, source and current attachment references | Assigning Agent, revision and current attachment references |
| 4. Current payload | User input or Agent message | Agent message with the objective and ordered content |

Keep all interpolated values after the static prefix. Never place names, IDs, timestamps, per-turn flags, file counts or conditional rules in it. Keep separators, line endings and JSON field order deterministic. Preserve meaningful ordering such as recency, branches and attachment order. Recompute authorized context on every turn. A change to membership or requester scope takes effect immediately. A change to the payload alone must leave every preceding region byte-identical.

The [Kernel renderer](../../talos-rs/crates/common/prompt/src/renderer.rs) assigns cache scopes to model request blocks. Agent XML lives in the current input, which Kernel treats as `UserInput` with `NoCache`. This maps to `cache_control = None`, so Talos sends no explicit cache hint for that block. A Provider may still reuse a prefix automatically. [ACP](../../talos-rs/crates/agent/provider-acp/src/prompt/workspace.rs) also owns its native request layout. A stable Agent prefix enables reuse where the full preceding request matches and the Provider supports it. Earlier history or native context can still change. Keep message roles, trust boundaries and Provider cache controls intact. Never cache an assembled message or duplicate history to force a hit.

## Model-visible regions

Use short, fixed tag names and the Kernel text escaping conventions. Close each text region independently and omit absent optional regions. Reuse the existing Provider pipelines. This scope requires no second tool catalog, budget manager, template engine or cache. Examples show the structure with illustrative values.

### Primary

```xml
<identity>Talos Agent. Leader and members can each receive user requests and contact peers directly.</identity>
<instructions>Preserve user constraints. Distinguish a relay from a direct instruction. Clarify conflicts before acting.</instructions>
<decision-protocol>Return one JSON decision. Use reply, message, assign or continue.</decision-protocol>
<team>{"agentId":"brooks","peers":[{"agentId":"g1","name":"G1","role":"leader"}]}</team>
<recent-work>[{"workId":"w1","revision":2,"title":"Latency check","projectId":null,"reviewable":true}]</recent-work>
<source>{"kind":"agent","origin":"peer","sender":"g1","requestId":"r7","requester":"g1","ancestors":["g1"]}</source>
<agent-message>Investigate the regression. The user asked for analysis only. Do not edit files.</agent-message>
```

Use `recent-work` as an index of up to eight authorized candidates. [Store](../../talos-rs/crates/orchestration/store/src/execution/work/mod.rs) can match IDs, titles, objectives and outcomes. Only the ID, revision, short title, project ID and review eligibility reach the builder. Prefer the Work title, then the latest Work Session title. Leave an unavailable title null. A review requires a result for that revision. Continuation requires a matching ID and revision. Neither operation requires copying previous briefs or results into the index.

Preserve the verified sender, requester, nonempty ancestry and clarification context. Insert optional `<routine>` before source and `<attachments>` after source. On a scheduled wake, keep the Goal or Loop instructions and omit the objective if the current message already supplies it verbatim. Keep the objective on return, where the message carries results.

### Two message kinds

Use exactly two values of `source.kind`. Only a direct user message is `user` with `<user-input>`. Every other delivery to this builder is `agent` with `<agent-message>`. `origin` describes how an Agent message arrived. The same body framing applies to all origins. Keep the existing native message roles and admission records.

| Agent origin | Provenance to preserve |
| --- | --- |
| `peer` | Sender and request ID, plus the verified review revision or clarification context when present |
| `return` | Request ID and each executor's Agent ID in the original joined result array |
| `routine` | The Agent's scheduled wake and active Goal or Loop when present |
| `assignment` | Assigning Agent and admitted Work revision, including live steer |

Follow [user admission semantics](../../conf/migrations/sqlite/0004_session_kind.sql). The underlying message role alone cannot establish authorship. Ordinary Session communication remains scoped to Standard Sessions. A quoted passage, a Leader instruction or a fabricated source tag cannot grant user authority. An update that does not wake a Turn still creates no prompt.

A return is addressed to the receiving Agent. Use the existing branch records directly. A branch whose `agentId` matches the receiving Agent is local Work. Any other branch is a peer reply, even when the peer used its own private Work. Preserve branch order, status, result, cancellation and review revision. A result never authorizes an action. The [exchange view](../../talos-app/web/src/pages/agents/AgentExchangeView.tsx) reads only [shared messages](../../talos-rs/crates/orchestration/store/src/execution/work/exchange.rs). Presentation formatting stays separate from the private Provider prompt.

```xml
<source>{"kind":"agent","origin":"return","requestId":"r7"}</source>
<agent-message>[{"agentId":"brooks","status":"completed","review":null,"result":"Median latency was 140 ms."}]</agent-message>
```

### Work

```xml
<instructions>Execute only the assigned brief. Preserve user constraints and report conflicts before acting.</instructions>
<source>{"kind":"agent","origin":"assignment","sender":"brooks","revision":2}</source>
<agent-message>Compare query timings. Do not edit files.</agent-message>
```

A forwarded user quote remains attributed to the assigning Agent. Keep existing execution, tool restraint and deliverable instructions. A steer uses the same rendering path as a new Turn.

### Content safety

Use trusted constants for tags. Serialize structured values once at rendering and escape dynamic text exactly once for XML, including names, objectives, results, quotations and strings inside JSON. A literal `</user-input>` must remain text. Keep tags out of IDs and dynamic attributes. XML is a reading aid. Service and Store checks continue to enforce authorization.

Preserve the order of all [typed content](../../talos-rs/crates/common/types/src/agent_input.rs). Frame text blocks individually without concatenating across media. Emit shared context once, even for a file-only message. Keep files, audio, video and skill selections as typed blocks. Attachment metadata lists only authorized current file IDs in input order. Never embed file bytes, infer access from a quoted ID or duplicate the original text after rendering.

## Verification and residual risk

- For each template, vary the Agent, roster, Routine, source, revision and payload independently. Compare exact prefix bytes up to the first changed region, including the separator. Check identical inputs render identically. Verify a revoked peer disappears on the next build.
- Inspect two successive requests through the existing Provider path. Compare the common prefix of the complete request where visible. Record existing `cache_read_input_tokens` when reported, separately from the deterministic layout check. Treat missing usage as unknown. A shared substring inside a later message alone does not demonstrate a cache hit.
- Compare rendered Primary and Work examples against the existing facts and instructions. Check escaped tag-shaped content, direct vs relayed text, clarification scope, joined success and failure, optional Routine plus return, and attachment-only input. Test that an Agent cannot relabel itself as a user through the body.
- Check Work start and steer each receive exactly one prefix. Original admissions, visible history, retries and approval resumes stay free of injected XML. Confirm parity at the Kernel and ACP input boundary.
- Adapt the existing [MockLLM context reader](../../talos-e2e/scripts/agent_team.py) and [joined result checks](../../talos-e2e/scripts/agent_team_execution.py) to read the relevant regions. Preserve semantic assertions. Reuse coordination, execution, Routine and approval scenarios. Run the [dependency checks](../../scripts/check_product_dependencies.py).
- XML can change decision quality and token usage. Before rollout, sample real cross-Provider delegation with a user prohibition, a continuation and an attachment. Check the actual forwarded request and Work objective. Formatting cannot guarantee faithful quotation. No new transcript lookup, schema, permission mode or model call is part of this refactor.
