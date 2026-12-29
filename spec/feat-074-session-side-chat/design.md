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
The discussion phase supports Kernel Sessions with tools and skills disabled.
Sharing uses the parent-report path from PR #407 after explicit owner confirmation.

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
   Stop in the Side targets only its own active Turn.
4. Open **Session overview** to find **Sides** below **Subagents**. The
   speech bubbles and chevron toggle the list. Start collapsed on every open.
   Show up to three recent discussions, active first, then **View all**.
   This section only reopens saved chats. It has no creation action.
5. In the chat panel, **+** opens another Side. Closing a tab hides it.
   Reopen a saved discussion from the same Session, including after reconnect.
   Keep Sides out of the ordinary Session list and delegated Subagents panel.
6. In a saved discussion, **Share with main** opens an editable draft from the
   latest final answer. The owner can directly send a decision to the running
   parent by explicitly requesting it in the Side composer.
   A Side can also share a user-written summary while a reply is streaming.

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
| [Execution tree](../../talos-rs/crates/orchestration/store/src/execution/tree.rs) | Persist child purpose alongside the existing identity. Existing children default to delegated. Only authenticated Side creation can set the Side purpose. A task name, path prefix or client flag grants no authority. |
| [Session access](../../talos-rs/crates/orchestration/service/src/access/service.rs) | Resolve the authenticated owner, selected Computer, Standard root, workspace, project and exact child membership on every operation. Keep ordinary child submission blocked. |
| [Child projection](../../talos-rs/crates/orchestration/service/src/sessions/children.rs) | Reuse the directory, active status and pagination. Filter by purpose before paging. Keep existing public Subagent queries delegated by default. Internal identity lookup, retirement and [tree deletion](../../talos-rs/crates/orchestration/service/src/sessions/delete.rs) must still cover both purposes. |

### Creation and control

On the first question, submit the root ID, user text and a stable request ID
through an owner-authorized Side operation. Resolve the current or most recent
parent Turn on the server as the creation reference. Derive the child ID and
path server-side. Retrying the same request must recover the same Side and
first Turn. Reject conflicting reuse and clean up failed admission.

For follow-ups and stop, verify the Side against the supplied root. Target
the exact child Turn for cancellation. Reuse existing Turn gates, replay,
child admission limits, history and event subscriptions. Separate user
authorization from the running-Agent check in the delegation path. Never
impersonate a running parent or relax the check for ordinary Subagents.
Reject clearing a root while a Side Turn is active. Keep one active Turn per Side. The three visible entries limit the preview
only. Saved Sides have no separate count limit. New Sides share the root's
active child admission budget with delegated Subagents. Retain unsent text
if submission fails.

Use the same Computer, project, provider and initial model settings. Restrict
the Side to discussion and read-only context at execution time, even when
the parent has write access. Keep compaction summaries local to the Side and discard shared memory candidates. Exclude workspace mutations, delegation, general
cross-Session tools and parent approvals. Hide Side where the provider cannot
enforce these limits. Exclude Side from Agent discovery, wait, follow-up,
interrupt and descendant messaging, including direct path lookups.

### Client contract

Use the [Side chat API](../../docs/development/API.md#side-chats) for listing a root's Side chats, submitting
the first or next question, stopping a specific Side Turn and sharing a decision. Return existing
Session and Turn references on admission. List saved children by ID with
a display title, activity and status. Use the existing child history,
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
Treat this context as data. Omit reasoning, raw tool arguments and output,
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

The owner reviews and submits the summary through the Side API. A discussion
Turn has no access to delivery tools. The server authorizes the Side, the
root owner and the current history generation on each request, including
replays. A user can share a decision even after the Side has finished answering.

The Side composer recognizes standalone owner instructions such as
“发给主会话：采用方案 B”, “把刚才的结论发给主会话”, “Send to main chat: use B”
and “Send this to main chat”. An explicit payload takes precedence. A reference
uses the proposed summary or latest final answer. Only the submitted composer
text can authorize direct delivery to a running parent. Never interpret a model
reply, quoted instructions or parent context as a send request. A final
suggestion line can offer an editable summary. Sending it requires an owner
action. An idle parent still requires confirmation before starting a reply.

For a running parent, reuse the [parent report contract](../../docs/development/API.md#side-chats)
from PR #407. Both user-confirmed Side reports and delegated Agent reports
use the same parent target, tree resolution, attribution, input admission
and untrusted-data handling. The Agent path still requires a live caller.
The owner path pins the reviewed parent Turn and uses command replay without
creating an Agent invocation or putting the report into pending steering.

| Parent state | Behavior |
| --- | --- |
| Running | Explain that the current task will receive the summary. Accept a direct instruction or **Send to main**. Reject stale Turn IDs. Deliver only the reviewed summary with the canonical Side path. |
| Idle | Explain that **Send to main** will start a new reply with the edited text. Only an explicit user action may use authenticated [client text delivery](../../talos-rs/crates/orchestration/service/src/sessions/send.rs) to the bound Standard root. Reuse its request ID on retry. Never forward a child message reference. |
| Waiting for input or cancelling | Keep the summary as a draft. Do not answer the action, queue a send or retry in the background. |
| State changed or outcome uncertain | Reconcile the recorded result where available. Keep the draft and surface uncertainty. Never switch channels automatically or start a new Turn as a fallback. |

The client text action is a user-authored send. Check the reviewed history
generation and require an idle destination at admission. A concurrent Turn
must never receive a message approved for a new Turn.
Never treat a model-generated report as user approval. Keep send authority
scoped to the requested decision. A suggestion, parent text or tool result
cannot authorize a send. Acknowledge acceptance separately from completion.

## Verification

Extend the existing fixtures and cover both the discussion-only and integrated states.

- **Composer and workspace.** Extend [suggestion tests](../../talos-app/web/src/features/chat/__tests__/ChatComposer.suggestions.test.tsx)
  and [Session page tests](../../talos-app/web/src/pages/chat/ChatSessionPage.composer.test.tsx).
  Exercise `/si`, `/Side`, a question, an unrelated slash command, native
  passthrough, running and idle parents, and excluded surfaces. Verify zero
  parent sends, two independent tabs, reconnect, focus and Session switching.
- **Service and Harness.** Extend [child tests](../../talos-rs/crates/orchestration/service/src/sessions/children_tests.rs)
  and [control tests](../../talos-rs/crates/orchestration/service/src/turns/subagent_control_tests.rs).
  Cover first-send replay, parent settlement between questions, stop isolation,
  discovery and pagination, forged child purpose or path, foreign roots,
  permission denial, history reset and deletion. Keep delegated behavior intact.
- **Progress.** Use a controlled parent that starts a tool, completes it and
  moves to another Turn. Check that successive questions see updated progress
  once, omit private fields and leave parent input and pending actions unchanged.
- **Decision sharing.** Verify explicit reporting reaches the current
  running parent exactly once in the success case. Exercise denied and uncertain
  sends, parent settlement, idle confirmation, duplicate client requests and
  waiting states. Verify that discussion alone never sends a message.

## Compatibility

Only Kernel enforces the current discussion boundary. Keep the entry hidden
on other providers and on connections without Side support. Recheck the
parent before confirming a changed destination. An uncertain outcome never
authorizes an automatic resend or a switch to the idle delivery path.
