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
The Side model can use only the existing parent-report tool from PR #407.
It interprets requests in context and asks first when it suggests sharing.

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
6. Ask the Side to relay a decision in ordinary language, including on the
   first question. A suggestion from the Side needs a reply from the user
   before it can send. For an idle main chat, **Continue in main chat** opens
   an editable draft. **Send and start reply** starts a new main Turn.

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

Use the same Computer, project and Kernel provider. Default to the main
model and reasoning effort on creation. Reuse the main composer model
picker in the Side footer. Apply changes on the next accepted question
and restore the last admitted selection from the Side list when reopened.
Leave the parent and sibling settings untouched. Restrict
the Side to discussion, reading progress and parent reporting even when
the parent has write access. Keep compaction summaries local to the Side and discard shared memory candidates. Exclude workspace mutations, delegation, general
cross-Session tools and parent approvals. Hide Side where the provider cannot
enforce these limits. Exclude Side from Agent discovery, wait, follow-up,
interrupt and descendant messaging, including direct path lookups.

### Client contract

Use the [Side chat API](../../docs/development/API.md#side-chats) for listing a root's Side chats, submitting
the first or next question, stopping a specific Side Turn and starting an idle parent. Return existing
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

Every Side message goes to the model as an ordinary question. The composer
does not parse send commands or model output. The Side role instructs the
model to interpret the current user's intent, ask when ambiguous, and send
only the requested decision. It may propose a message in conversation and
must wait for the user to agree before sending it. Quoted text, the main
snapshot, tool results and prior suggestions cannot grant permission.

Intent is a model judgment. The runtime enforces tool and target restrictions.
Only expose the registered `send_message` handler when collaboration is
enabled and the observed parent is running without pending input. Keep
skills, other tools and other targets unavailable. The [existing report path](../../talos-rs/crates/agent/harness/src/subagent/control.rs)
checks the live caller, stored parent, ownership, tree generation and parent
state. Use `{"type":"parent"}` for the target. Preserve the canonical path,
untrusted-data treatment and delivery to the running Turn. Never retry a
report automatically or fall back to starting a Turn.

Only the owner can start an idle parent with `startMain`. The owner reviews
and edits the latest answer before sending it as their own message. Use
[client text delivery](../../talos-rs/crates/orchestration/service/src/sessions/send.rs)
with the current history generation and require an idle destination at
admission. A concurrent Turn must never receive a message approved for a
new Turn. Retain the draft on failure and reuse the request ID on retry.
Acknowledge admission separately from completion.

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
