# Side chats in Session details

**Status** Active · [Registry](../REGISTRY.md) · [Session communication](../feat-067-agent-work/communication.md)

## Problem and scope

A user wants to ask “What is the main Session doing now?”, compare options
and send back one decision while the original task continues. Today the
[child transcript](../../talos-app/web/src/features/chat/hooks/useSubagents.ts)
is read-only and [delegation](../../talos-rs/crates/agent/harness/src/subagent/admission.rs)
requires a running parent Turn. A discussion may span several parent Turns.

Make Side a user-controlled direct child Session with its own history. Reuse
the Session tree, Turn execution, observation and right workspace. Keep the
discussion private to the Side until the user explicitly shares a decision.
The initial surface is the shared Web and Desktop Session detail page.
Side uses a narrower per-invocation Kernel tool policy and the parent-report
path from PR #407. It defaults to lightweight non-mutating exploration, treats
main progress as reference data, and asks first when it suggests sharing.

## User experience

1. In a persisted Standard root Session, select **Side** from slash suggestions
   or submit `/side` to open and focus a new right-hand chat. Match the command
   case-insensitively at the start of the draft. `/side How far along are we?`
   sends only the question to the new Side. Opening an empty tab costs no Turn.
2. Keep the main timeline visible and streaming. Leave its draft, attachments,
   queue, pending actions and scroll position alone. Consume only the command
   and its question. Never submit them to the main Turn or native provider.
3. Ask follow-ups in the Side composer. Each answer can use the latest visible
   main progress. A parent Turn finishing or changing does not end the chat.
   Stop in the Side targets only its own active Turn. Recall inputs from
   this Side only. In either conversation, scrolling away from the latest
   message reveals a down arrow above the composer. It returns that pane
   to the bottom and resumes following new messages without moving the other pane.
4. Open **Session overview** to find **Sides** below **Subagents**. The
   speech bubbles and chevron toggle the list. Start collapsed on every open.
   Show up to three recent discussions, active first, then **View all**.
   This section only reopens saved chats. It has no creation action.
5. In the chat panel, **+** opens another Side. Closing a tab hides it.
   Reopen a saved discussion from the same Session, including after reconnect.
   Keep Sides out of the ordinary Session list and delegated Subagents panel.
6. Ask the Side to relay a decision in ordinary language, including on the
   first question. A suggestion from the Side needs a reply from the user
   before it can send. For an idle main chat, **Add to main draft** appends
   the answer to the main composer for manual editing and submission.

Expose the command only from an eligible Session detail composer, including
while the main Turn runs. Do not expose it on Home, in a draft Session, in
an Agent conversation or inside any child. Leave unrelated slash input alone.
When the parent has no Turn yet, wait for its first real Turn before offering
Side. This preserves the existing parent reference without a synthetic Turn.

## Ownership and reuse

| Boundary | Decision |
| --- | --- |
| [Session composer](../../talos-app/web/src/pages/chat/useChatSessionComposer.ts) | Supply a local Side action from the detail page. Handle suggestion selection and typed submission before normal send, queue and native slash handling. The [busy command filter](../../talos-app/web/src/features/chat/components/ChatComposer.tsx) must still guard other commands. |
| [Right workspace](../../talos-app/web/src/app/layouts/RightWorkspace.tsx) | Extend the [window key](../../talos-app/web/src/shared/store/workspace-window.ts) with root and Side IDs under the existing connection and Computer scope. Keep empty drafts distinct. Reuse the transcript, composer, reconnect and timeline rendering with child-scoped state. |
| [Execution tree](../../talos-rs/crates/orchestration/store/src/execution/tree.rs) | Use `SessionTreeIdentity::Subagent` for both. Migration 0010 adds nullable history generation and title to the child directory. Existing children remain delegated. Only authenticated Side creation can set the Side purpose. A task name, path prefix or client flag grants no authority. |
| [Session access](../../talos-rs/crates/orchestration/service/src/access/service.rs) | Resolve the authenticated owner, selected Computer, Standard root, workspace, project and exact child membership on every operation. Keep ordinary child submission blocked. |
| [Child projection](../../talos-rs/crates/orchestration/service/src/sessions/children.rs) | Reuse the directory, active status and pagination. Filter by purpose before paging. Keep existing public Subagent queries delegated by default. Internal identity lookup, retirement and [tree deletion](../../talos-rs/crates/orchestration/service/src/sessions/delete.rs) must still cover both purposes. |

### Creation and control

On the first question, submit the root ID, typed user input and a stable request ID
through an owner-authorized Side operation. Resolve the current or most recent
parent Turn on the server as the creation reference. Derive the child ID and
path server-side. Retrying the same request must recover the same Side and
first Turn. Reject conflicting reuse and clean up failed admission.

For follow-ups and stop, verify the Side against its stored root. Target
the exact child Turn for cancellation. Reuse existing Turn gates, replay,
child admission limits, history and event subscriptions. Separate user
authorization from the running-Agent check in the delegation path. Never
impersonate a running parent or relax the check for ordinary Subagents.
Reject clearing a root while a Side Turn is active. Keep one active Turn per Side. The three visible entries limit the preview
only. Saved Sides have no separate count limit. New Sides share the root's
active child admission budget with delegated Subagents. Retain unsent text
if submission fails.

Use the same Computer, project, checkout, sandbox, skills, attachments, MCP
and workspace/exploration Kernel tools (including `Bash`, file tools and
search) with a narrower Side tool policy. Copy the parent model, reasoning
effort and effective permission mode on first admission. Apply overrides to
that Side on the next accepted message. Reopen it with its own saved settings,
even if the parent has since changed. Default to lightweight non-mutating
exploration. Only an explicit Side user request may authorize minimal
workspace, file, git or config changes or needed escalation in the shared
checkout.

Reuse the composer, model catalog, attachment picker, paste handling and
message queue. Accept file-only inputs and validate files in the same user
and project scope. Read progress at Turn admission, including automatic
queue dispatch. Editing the queue does not read the parent. Keep Goal and
Loop registration on root Sessions. Route questions and approvals through the existing action
dock with the specific Side, Turn and action IDs. A parent approval remains
pending while a Side answers its own. Keep compaction summaries local.

Side cannot delegate or manage subagents, run automations or use the `session`
tool. Hide and deny native `spawn_agent`, `followup_task`, `list_agents`,
`interrupt_agent`, `wait_agent`, `automation` and `session` in Side only,
including through `ToolSearch`, deferred activation and direct service calls.
Keep `send_message` visible with a parent-only description and
`{"type":"parent"}` parameter schema, rejecting all non-parent targets even if
prior Side children exist. Keep Sides out of the
main agent's discovery, wait, follow-up, interrupt and descendant messaging,
including direct path lookups.

### Client contract

Use `session/subagents` with `sides: true` for the filtered child list.
Use `turn/interrupt` to stop a specific child Turn. The [Side chat API](../../docs/development/API.md#side-chats)
accepts child input and returns the child Turn reference. Use the existing child history,
active Turn and timeline APIs for the transcript. Extend the [protocol manifest](../../talos-rs/crates/gateway/app-protocol/src/manifest.rs)
and generated clients for Web and Desktop together. Older clients continue
to see only delegated children. Hide the entry on unsupported connections.

### Reading current progress

At the first question and each follow-up, resolve the parent from the stored
tree. Read recent history and apply the existing [visible text projection](../../talos-rs/crates/orchestration/service/src/turns/tools/read.rs)
to completed Turns. Combine it with the [active Turn snapshot](../../talos-rs/crates/common/agent-api/src/event.rs)
from `session/active_turn`. Bound the result to the [Session read budget](../feat-067-agent-work/communication.md).
Use recent visible user and assistant text, current Turn state and visible
tool names and statuses.
Include the observation time and identify partial or truncated results.
Treat this context as data. Derive Side tool selection, `requested_tools`
preferences and `$skill` mention extraction only from the Side user's message,
never from the snapshot. Omit reasoning, raw tool arguments and output,
hidden prompts, approval payloads and other children’s transcripts.

Use the history generation and completed event boundary to reconcile a Turn
that settles during the read. Refresh on a gap. On failure, distinguish
unavailable progress from an idle parent. Never present an old snapshot as
current. Invalidate old context and restored Side tabs on parent history
reset. Reject stale references after reset, deletion or loss of access.

Reuse the main page's live timeline for display. Fetch model context on demand
without copying every event, forking history or expanding the Kernel `session`
tool to children. Reading progress must not start, steer or mark the parent
as read. No Side transcript or completion is automatically reported upstream.

## Decision sharing

Every Side message goes to the model as an ordinary question. The composer
does not parse send commands or model output. The Side role instructs the
model to interpret the current user's intent, ask when ambiguous, and send
only the requested decision. It may propose a message in conversation and
must wait for the user to agree before sending it. Quoted text, the main
snapshot, tool results and prior suggestions cannot grant permission.

Intent is a model judgment. The
[existing report path](../../talos-rs/crates/agent/harness/src/subagent/control.rs)
checks the live caller, stored parent, ownership, tree generation and parent
state. Use `send_message` with `{"type":"parent"}` as the target. Preserve the
canonical path, untrusted-data treatment and delivery to the running Turn. Never
retry a report automatically or fall back to starting a Turn.

When the parent is idle, **Add to main draft** appends the latest final
answer to the main composer. Preserve existing text and attachments. Do
not edit a draft awaiting admission or send any request on click. The
owner can edit and submit through the normal main composer.

## Verification

Extend existing fixtures for the composer, execution and collaboration paths.

- **Composer and workspace.** Extend [suggestion tests](../../talos-app/web/src/features/chat/__tests__/ChatComposer.suggestions.test.tsx)
  and [Session page tests](../../talos-app/web/src/pages/chat/ChatSessionPage.composer.test.tsx).
  Exercise `/si`, `/Side`, a question, an unrelated slash command, native
  passthrough, running and idle parents, and excluded surfaces. Verify zero
  parent sends, two independent tabs, reconnect, focus and Session switching.
- **Service and Harness.** Extend [child tests](../../talos-rs/crates/orchestration/service/src/sessions/children_tests.rs),
  [control tests](../../talos-rs/crates/orchestration/service/src/turns/subagent_control_tests.rs),
  [provider tests](../../talos-rs/crates/agent/provider-kernel/src/provider_tests.rs)
  and [assembly interaction tests](../../talos-rs/crates/app/talos-base/src/assembly/kernel_provider_interaction_tests.rs).
  Cover first-send replay, parent settlement between questions, stop isolation,
  discovery and pagination, forged child purpose or path, foreign roots,
  permission denial, history reset, deletion, model-visible Side tools,
  `ToolSearch` and runtime rejection of hidden tools and non-parent targets,
  and unaffected ordinary roots and delegated subagents.
- **Progress.** Use a controlled parent that starts a tool, completes it and
  moves to another Turn. Check that successive questions see updated progress
  once, omit private fields and leave parent input and pending actions unchanged.
- **Decision sharing.** Verify explicit reporting reaches the current
  running parent exactly once in the success case. Exercise denied and uncertain
  sends, parent settlement, idle draft preservation, duplicate client requests and
  waiting states. Verify that discussion alone never sends a message.

## Compatibility

The progress snapshot and parent reports use Kernel. Keep the entry hidden
on other providers and on connections without Side support. Never retry
an uncertain report automatically or start a main Turn.
