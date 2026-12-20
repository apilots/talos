# 1 · Authorized Session communication

[Agent Work](design.md) · [Owner #292](https://github.com/apilots/talos/issues/292) · [Acceptance](recovery.md#verification-contract)

## One boundary for reads and sends

Enable the Kernel `session` Tool by default on embedded and standalone Workers. Resolve the live caller and call ID locally. Use `send_message` for a running delegated subagent and `session` for independent primary Sessions. The Tool requires no Server connection. Clients retain `session/list` and `session/history`. For `session/send`, the Gateway authenticates the client, checks access and routes to the same Worker operation via an embedded call or authenticated RPC.

Require the caller Session, forward source and destination to be existing ordinary primary Sessions on one machine under the same account. A direct client text send needs only the destination. Reject cross-machine references, unknown bindings, child and dedicated work Sessions. Never reroute. Derive identity and scope from trusted bindings independently of permission mode.

External policy allows, denies or requests confirmation. Bind any approval to the exact invocation, target, generations and content. Verify committed proof on resume and consume it once for the logical send. Denial, missing proof or changed content cannot authorize dispatch. Model arguments and feedback forms grant no permissions.

## Discovery and history

- `list` browses recently active primary Sessions. Optionally restrict the results by exact `projectId`, exact `sessionId` or both. Include unassigned Sessions by default.
- `search` finds Sessions by a required nonblank `query` in the Worker title, optionally restricted by `projectId`. Match a literal substring with ASCII case folding. Return all matching Sessions even when titles coincide.
- Both actions apply scope and filters before pagination. Sort by recent activity descending, breaking ties by Session ID. Return `sessionId`, `title` and `hasActiveTurn`. Keep cursors bound to the action and its filters. Use the exact Session ID for both `read` and `send`.
- `read` pages canonical user and visible Agent text from completed Turns, newest message first both within and across Turns. Pass `nextCursor` as `cursor` for older messages from the same snapshot. Include message and Turn references. Report active state separately. Omit reasoning, Tool arguments and hidden context. Never mark read, mutate or start the target.
- Bind cursors to caller, generation and query scope. For history include the target generation, high-water mark and position within the Turn. Recheck every page. Fit the serialized Tool result within 10,000 bytes, preserving IDs and cursor continuity. Mark shortened text as truncated.

## Direct send

Accept text or an authorized forward by Turn and message reference. Preserve the original message ID and author separately from the forwarder and destination input ID. Approval does not change authorship. Protect source details on history reads. Treat received text as untrusted input. It cannot answer a pending action or activate automation.

Bind the trusted Tool invocation or authenticated client `clientRequestId` to one payload and destination. Use one stable destination message ID across attempts. Recheck access and generation before admission and replay. Deduplicate concurrent and repeated requests across Turn transitions. Conflicting reuse fails. Check for prior acceptance before retrying an uncertain result.

| Target state | Worker action |
| --- | --- |
| Running | Append to the existing Turn via the same [`admit_input` primitive as subagents](../../talos-rs/crates/app/talos-worker/src/agent/subagent/control.rs). Keep primary Session authorization separate. |
| Idle | Use the existing Worker start path to start a Turn with the message. |
| Waiting for input or transient failure | Recheck state after five seconds. Allow three retries after the first attempt, all inside the request. |
| Permanent error | Return immediately without retry. |

Return success only when the Worker confirms acceptance. Execution may still be running. On exhaustion report failure without claiming an uncertain input was rejected. No pending receipt, delivery queue, background retry or restart compensation. [Agent Work](design.md) is a separate future feature.

## Causal limits

Preserve trusted origin and chain information for both append and start. Reject self-sends, repeated targets in the same chain and exhausted hop budgets. Count each logical send once. A fresh user instruction or explicit approval for a new independent send can establish a new chain. Forwarding text cannot reset the budget.
