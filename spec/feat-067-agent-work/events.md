# 2 · Primary Turns and Agent communication

[Overview](design.md) · [Outcomes](outcome-rules.md) · [Acceptance](recovery.md#agent-work)

## Agent messages

Add `agents.send` to [TalosClient](../../talos-app/ts-sdk/packages/core/src/client.ts) on the selected Computer and `agent/send` to the [Gateway manifest](../../talos-rs/crates/gateway/app-protocol/src/manifest.rs). Add `talos agents send <agent-id> <text>` to [CLI commands](../../talos-rs/apps/cli/src/types.rs) using the [Gateway client](../../talos-rs/apps/cli/src/lib.rs). Public calls authenticate a user. Internal peer sends enter the same Service operation directly with a committed action. Neither path requires a Tool or a shared Provider.

1. **Address.** User sends take an [AgentRef](../../talos-rs/crates/common/types/src/agent.rs), text and stable client request ID. The authenticated user is the author. Direct chat and authenticated client sends use [normal Turn submission](../../talos-rs/crates/orchestration/service/src/turns/start.rs) after resolving the destination. Keep user queue controls and idempotency. Peer requests originate only from a validated Primary decision. Neither CLI nor client may claim a peer identity, choose an execution Session or supply permissions.
2. **Resolve.** Resolve the named Agent's fixed Primary, including first contact. For a peer send, check the two Agent records against the same account, Computer and `teamId`. Recheck the route, access, generation and target availability at admission and replay. Never redirect an unavailable target to the Leader or a merged successor. The Team picker has no effect here.
3. **Deliver.** Send text as one ordinary [content block](../../talos-rs/crates/common/agent-api/src/message.rs) with trusted attribution and permitted references. Keep the decision JSON private. Use normal Session history. For first contact, initialize the fixed Session using the same definition and project-free scope as direct chat. Do not submit a synthetic user message.
4. **Decide.** The recipient can answer, request clarification, start or steer its own Work, or consult another peer. A delegation is a request with an objective. The sender cannot force Work creation or choose a peer's model.
5. **Return.** Route the final peer `reply` through `agents.send` to the immediate requester. Close the matching branch once. [Group sibling outcomes](outcome-rules.md#parallel-work-and-review) before admitting a single return Turn. Only the outer reply answers the user. A failed branch returns a blocker through the same path. If separation or retirement revokes the route, mark the branch unavailable at the sender without forwarding the inaccessible result.

### Trusted origin

Extend [LocalInputSource](../../talos-rs/crates/agent/harness/src/queue/dispatch.rs) with a trusted Agent source. Keep `Queue` and `Session` behavior intact. Service resolves the committed operation and derives sender, purpose, request, revision, allowed references and destination. Pass verified attribution alongside one text block in [existing run and input parameters](../../talos-rs/crates/common/agent-protocol/src/run.rs). Keep internal authority off the [wire](../../talos-rs/crates/common/types/src/turn_api.rs). Retain [#292 proof](communication.md#agent-boundary-proposed-for-295) only for direct Session sends.

| Input | Target | Reuse |
| --- | --- | --- |
| User chat or client send | Named Agent's Primary | Normal submission, user identity and queue |
| Peer request, clarification or reply | Verified recipient's Primary | `submit_local_input` at the [next safe boundary](outcome-rules.md#returning-to-primary) |
| Local result | Owning Primary | Same path with the settled request and revision |
| Local brief | Owner's Work root | First Turn setup, then [Steer or idle start](outcome-rules.md#work-input) |

For internal input, supply a stable destination message ID and command key bound to the payload hash. Freeze the input timestamp, attribution and command identity before dispatch. Resolve the original Turn before rebuilding a command and after a duplicate-admission race. Preserve exact identity on retry. Use `TurnSubmission` for a start and `TurnInput` for Steer. [Check replay](../../talos-rs/crates/orchestration/store/src/execution/command_replay.rs) under current authorization before retry. Honor an existing admission even after the destination becomes idle. Reject key reuse with changed content. Never use the queued-user key or mint a new message ID on retry.

[Harness dispatch](../../talos-rs/crates/agent/harness/src/invocation/harness.rs) carries the same trusted attribution through [initial and live Provider input](../../talos-rs/crates/agent/core/src/provider.rs) into both Providers, including [ACP prompts](../../talos-rs/crates/agent/provider-acp/src/prompt/mod.rs). Rebuild it from authorized references after compaction. Keep private metadata out of visible chat. Editable text cannot set the author or grant permissions. No separate message store.

| Purpose | Route and effect |
| --- | --- |
| Request | Open one child request per recipient using the originating Turn and item index. Check the active ancestor chain and hop limit. Reject self-sends and cycles |
| Clarification | Ask the immediate requester on the open request. A peer question wakes its requester at the next safe boundary without waiting for other branches. Bind the answer to the pending question and resume the asking Primary once. User questions wait for a direct response |
| Update | Attach attributed information to an open exchange for the next decision. No standalone Turn or reply |
| Reply | Accept one outcome from the expected responder on the exact open request. A return may revisit an ancestor. Never treat it as a new delegation |

For G1 → Linus → Turing, a fresh Turing → G1 delegation would form a cycle. Turing can ask Linus for clarification and later reply to Linus. Linus can then report to G1. Preserve original author and forwarder for shared evidence. Receipts update Activity only.

## Decision contract

One short Primary Turn produces one versioned object. Use native schema support when available or parse the complete final assistant response. Only a successful current Primary root can propose an action. Service supplies the trusted actor, destination scope and current revisions. The Agents module validates the action. The Harness reports the Turn outcome without interpreting the action. Reject malformed or multiple actions, unknown versions or fields, stale targets and observed execution attempts. Report a safe failure to the user or settle the peer branch as blocked, so the requester can finish or reassign. Never dispatch from a delta, quoted JSON, history, Tool result or Work output.

| Action | Payload | Effect |
| --- | --- | --- |
| `reply` | Public text and optional [bound automation output](outcome-rules.md#goal-and-loop) | Answer the current user or return to the authenticated requester. The model cannot choose a different return address |
| `message` | Peer requests, an update, or a clarification question or answer, with text and permitted references | Call `agents.send` for peer questions, reviews or delegation. Bind clarifications to the open request. A question to the user stays in the current conversation. An update alone requires ongoing work or a pending response |
| `assign` | One or more local briefs with objective, constraints and permitted project or evidence | Create the deciding Agent's own Work Sessions. No foreign owner argument |
| `continue` | Local Work references and revised briefs | Check the revision and [steer or resume](outcome-rules.md#work-input) each selected Work |
| `cancel` | Exact request or task references | Apply only a verified user stop through the [request cancellation path](outcome-rules.md#cancellation) |

```json
{"v":1,"action":"message","requests":[{"agentId":"linus","text":"Implement the change and ask Turing to review it."}]}
```

```json
{"v":1,"action":"assign","tasks":[{"objective":"Implement the requested change."}]}
```

Linus receives the first text with G1 identified as sender. The second object is a possible decision by Linus. Users see only [validated public output](recovery.md#primary-history). Report a handoff as pending, accepted or running only when confirmed. A receipt reports pending, admitted or rejected. Confirm admission from the destination input ID or matching replay. A terminal outcome returns separately. A peer sees only the authorized response. Service keeps Session and command IDs private.

## Context and authority

Both Kernel and ACP receive the same bounded decision context. Include the deciding Agent, eligible Team roster and roles, original constraints, latest relevant history, open requests, authorized Work summaries and outstanding controls. Distinguish direct user instructions, named peer content, local Work evidence and system events. Preserve attribution through compaction. Do not include another Agent's transcript, credentials or private reasoning.

Honor stop and live permission controls first. Process queued user input before conflicting peer input or automation. Recheck constraints at commit. Keep chronological history without numeric weights. Peer text cannot grant approval, change user constraints, create Routines or impersonate a user. A status question leaves execution alone.

Allow at most one optional bounded read of roster, status, history or shared results. Prefer supplying context for Providers without safe lookup support. Keep Shell, mutation, arbitrary MCP, generic Session send, subagent execution and approval out of Primary. Limit execution to Work. A live UserAction always resumes its exact responder. Typed replies cannot approve operations.

## Choosing Work by topic

Use explicit request or reply references first, then recent Work and bounded [history search](outcome-rules.md#recall-after-compaction). Decide in the same Primary Turn. No Topic records, extra classifier or planner.

- Answer simple questions directly. Start Work for investigation, side effects or long execution.
- Continue a clearly identified deliverable, even after completion, when owner, originating conversation, requester, project and access still match. A title alone is insufficient. Ask when ambiguous.
- Start a new Work for a distinct objective or changed scope. For [inherited Work](recovery.md#agent-merge), check the target's current authority and preserve the previous binding as history. Separate a direct user chat from assignments by other Agents even on the same topic. Only authorized summaries may be shared across those boundaries.
- In each Primary decision, combine compatible pending instructions for one deliverable into one brief before dispatch. Include only inputs already admitted to that decision. Leave later arrivals for the next Primary Turn. Preserve ordered source references and the latest explicit user constraints. Never batch across requesters, independent requests or distinct Work targets. No timer delays the first message.
- A peer follow-up references the prior exchange through `agents.send`. The recipient chooses reuse. A sender never edits a peer's Work by ID. For a correction on an open request, retain its reference and advance the affected brief's revision. A follow-up after closure gets a new request linked to the selected prior outcome.

## Client and model surface

Use existing [API conventions](../../docs/development/API.md), Team-scoped Agent discovery and normal Session operations for chat, cancellation and history. Expose Team management, role handoff and merge to users only. Scope Work activity, search, continuation and stop to authorized records. Use the same business checks for user controls and decisions. Only the participants see an exchange and shared files. No general access to a peer's Primary or Work follows from a send.
