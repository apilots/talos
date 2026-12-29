# 1 · Authorized Session communication

[Agent Work](design.md) · [Owner #292](https://github.com/apilots/talos/issues/292) · [Acceptance](recovery.md#verification-contract)

## One boundary for reads and sends

Enable the Kernel `session` Tool by default on the selected Computer. Resolve the live caller and call ID locally. Use [`send_message`](modules.md#subagent-calls) within an authorized parent/child tree and `session` for independent Standard roots. Only a running descendant or the running direct parent accepts `send_message`. The Tool runs locally. Clients retain `session/list` and `session/history`. For [`session/send`](../../talos-rs/crates/orchestration/service/src/sessions/send.rs), authenticate the client, check access and use the same [local admission path](../../talos-rs/crates/orchestration/service/src/turns/tools/send.rs).

Require the caller, forward source and destination to be independent Sessions on the same Computer and account. A direct client text send needs only the destination. Reject unknown bindings and cross-machine references. Never reroute.

External policy allows, denies or requests confirmation. Bind any approval to the exact invocation, target, generations and content. Verify committed proof on resume and consume it once for the logical send. Denial, missing proof or changed content cannot authorize dispatch. Model arguments and feedback forms grant no permissions.

## Discovery and history

- `list` browses recently active Standard roots. Optionally restrict the results by exact `projectId`, exact `sessionId` or both. Include unassigned Sessions by default.
- `search` finds Sessions by a required nonblank `query` in the Session title, optionally restricted by `projectId`. Match a literal substring with ASCII case folding. Return all matching Sessions even when titles coincide.
- Both actions apply scope and filters before pagination. Sort by recent activity descending, breaking ties by Session ID. Return `sessionId`, `title` and `hasActiveTurn`. Keep cursors bound to the action and its filters. Use the exact Session ID for both `read` and `send`.
- `read` pages canonical user and visible Agent text from completed Turns, newest message first both within and across Turns. Pass `nextCursor` as `cursor` for older messages from the same snapshot. Include message and Turn references. Report active state separately. Omit reasoning, Tool arguments and hidden context. Never mark read, mutate or start the target.
- Bind cursors to caller, generation and query scope. For history include the target generation, high-water mark and position within the Turn. Recheck every page. Fit the serialized Tool result within 10,000 bytes, preserving IDs and cursor continuity. Mark shortened text as truncated.

## Direct send

Accept text or an authorized forward by Turn and message reference. Preserve the original message ID and author separately from the forwarder and destination input ID. Approval does not change authorship. Protect source details on history reads. Treat received text as untrusted input. It cannot answer a pending action or activate automation.

Bind the trusted Tool invocation or authenticated client `clientRequestId` to one payload and destination. Use one stable destination message ID across attempts. Recheck access and generation before admission and replay. Deduplicate concurrent and repeated requests across Turn transitions. Conflicting reuse fails. Check for prior acceptance before retrying an uncertain result.

| Target state | Local action |
| --- | --- |
| Running | Append to the existing Turn via the same [`admit_input` primitive as subagents](../../talos-rs/crates/agent/harness/src/subagent/control.rs). Keep Standard root authorization separate. |
| Idle | Use the existing Turn start path to start a Turn with the message. |
| Waiting for input or transient failure | Recheck state after five seconds. Allow three retries after the first attempt, all inside the request. |
| Permanent error | Return immediately without retry. |

Return success only on confirmed admission. Execution may still be running. On exhaustion report failure without claiming an uncertain input was rejected. No pending receipt, delivery queue, background retry or restart compensation.

## Agent boundary proposed for #295

Restrict #292 to [Standard](design.md#session-kind) roots. Exclude Primary, Work and all children as callers, targets and forward sources. Apply the kind and root filters in [Store](../../talos-rs/crates/orchestration/store/src/session/store.rs) before counting, sorting or slicing a page, including the [ordinary sidebar](../../talos-rs/crates/orchestration/service/src/sessions/list.rs) and [Tool catalog](../../talos-rs/crates/orchestration/store/src/execution/catalog/session_list.rs). Recheck exact IDs, cursors, client sends and replay. The existing `primary_session_state` and `list_primary_sessions` names refer to roots. Require Standard explicitly for #292. A project filter or missing Agent binding cannot establish eligibility. Keep [Agent-filtered queries](../../talos-rs/crates/orchestration/service/src/access/service.rs) distinct from ordinary browsing. An explicit `boundAgentId` filter requires Agent access and selects its fixed Primary. Work history remains scoped to the Work operation. Enforce Standard at both [client send](../../talos-rs/crates/orchestration/service/src/sessions/send.rs) and Store admission.

[Agent messages and Work returns](events.md#trusted-origin) reuse input admission and replay. A settled action supplies their authority. Keep [#292 live proof](../../talos-rs/crates/orchestration/store/src/execution/session_send.rs), [visited Sessions](../../talos-rs/crates/orchestration/service/src/turns/tools/send.rs), synchronous retries and append-to-running behavior specific to direct sends. Only the owner can [steer Work](outcome-rules.md#work-input).

## Causal limits

Preserve trusted origin and chain information for both append and start. Reject self-sends, repeated targets in the same chain and exhausted hop budgets. Count each logical send once. A fresh user instruction or explicit approval for a new independent send can establish a new chain. Forwarding text cannot reset the budget.
