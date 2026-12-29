# Agent Work and authorized Session communication

**feat-067 · Draft** · [Registry](../REGISTRY.md) · [Runtime baseline](https://github.com/apilots/talos/commit/7a14390cf70d67bff55a303c0c729c5e20b82225)

[Session communication #292](https://github.com/apilots/talos/issues/292) shipped for [ordinary Sessions](communication.md). [Agent Work #295](https://github.com/apilots/talos/issues/295) proposes the behavior below on the [single-node runtime](../archive/2026/refactor-056-server-worker-boundary/design.md).

[refactor-058](../refactor-058-harness-extraction/design.md) shipped in [#367](https://github.com/apilots/talos/pull/367). #295 adds Agent collaboration rules, two Session kinds and their storage changes to that runtime. Keep one execution path and preserve #292 for Standard Sessions.

## Module boundary

The selected **Talos Computer** runs the full product runtime. A local client or a direct connection enters its Gateway. Remote access can go through Talos Connections for authentication, Computer discovery and Relay. All Agent decisions, execution and business data stay on the selected Computer.

![Target runtime calls on a Talos Computer](assets/agent-execution.svg)

[Service and Agents](modules.md#crate-ownership) are sibling product modules. Service checks access and submits authorized commands. The Agents module owns collaboration rules. The shared [`talos-harness`](modules.md#execution-boundary) runs Standard, Primary, Work and child Turns. Kernel and ACP are alternative Providers behind the [`talos-agent` contracts](modules.md#cargo-dependencies).

Standard and Work can use Subagent control where supported. Swarm is an independent consumer outside #295. Primary delegates through Service and never spawns a child.

## Product model

Each active Personal Agent has one long-lived writable **Primary Session** and can own many **Work Sessions**. Reserve the Primary ID at creation and initialize the Session on first use. The Team Leader is the default addressee. A user can address any member. Every member can answer, consult a peer, delegate, review or run its own Work with its own Provider, model, memory and permissions.

A Primary handles short decisions and replies. It may make one bounded read. Investigation, long-running execution and changes run in the owner's Work Sessions. The owner [chooses by topic](events.md#choosing-work-by-topic) whether to create a Work or continue one. Each executing Work uses one current root of kind Work. Inherited roots stay archived when a continuation starts on a new root. The Primary keeps the conversation, handoffs and outcomes. Execution detail stays in Work.

```mermaid
sequenceDiagram
    participant U as User
    participant G as G1 Primary (Leader)
    participant L as Linus Primary (Member)
    participant W as Linus Work
    participant T as Turing Primary (Member)
    U->>G: Implement the change
    G->>L: agents.send request
    L->>W: Start or continue implementation
    W-->>L: Result and evidence
    L->>T: agents.send review request
    T-->>L: agents.send findings after its own review
    L-->>G: agents.send summary
    G-->>U: Final answer
```

Arrows between Agents are [Service deliveries](events.md#agent-messages). Turing chooses its own review Work when inspection is needed. G1 neither routes the Linus–Turing exchange nor receives their private transcripts. A direct question to Turing takes the same path and may finish in one Turn.

### Agent Teams

A Team groups one user's Agents for an area of work. The Agents entry opens the Team list. Choose one Team to see its Leader and members. Sessions, Work, Routines, memory and Activity belong to each Agent. A Team has no inbox, execution context, permissions or scheduler.

- Use two levels in [Agents](../../talos-app/web/src/pages/agents/AgentsPage.tsx). Offer Team creation on the first level, Agent creation and a return action on the second. Never combine members from different Teams in a single list. Initialize Talos for the owner on the selected Computer. A Personal Agent belongs to exactly one group. [Use the existing Agent row](recovery.md#agent-ownership-and-leadership) for grouping. Computer-level Provider definitions do not create a separate copy of an Agent per viewer.
- Store `teamId` and `AgentRole` (`Leader` or `Member`) on the Agent and expose both in [AgentSummary](../../talos-rs/crates/common/types/src/agent.rs). Pin the Leader first. The first Agent becomes Leader, others join as Members. [Import existing Agents once](recovery.md#agent-ownership-and-leadership).
- Hand leadership to an existing or new Agent atomically. Require a successor when moving or deleting the Leader if members remain. Empty groups have no Leader.
- Route by saved role without a second Leader pointer. Leadership grants no extra authority. If the Leader is unavailable, address another member or change Leader.
- Resolve the default once. Switching views or Leaders never retargets an open exchange. Moving preserves the Agent's data and closes peer routes split by the move, even if the Agent moves back. Recheck both group IDs at every hop. No cross-Team collaboration.

### Handoff and full merge

Only the authorized user can change roles or merge Agents. Offer an existing member or a new Agent in the same Team as successor. Preview the affected identities, history, Work and Routines before confirming.

| Operation | Result |
| --- | --- |
| Hand off leadership | Swap the two saved roles. Each Agent keeps its own conversations, assignments, memory, Provider and schedules |
| Merge into an Agent | Transfer all retained history, Work and Routines to the target. Retire the source from active membership and routing. The target becomes Leader if either was Leader |

The target keeps one writable Primary, its identity, model and permissions. Show inherited Primary conversations, memory, Work summaries, files and linked results as attributed read-only history. Keep raw Work timelines private after a merge. Continue inherited Work in the target's own execution context. Existing links remain readable after authorization. Address new messages to the target explicitly. See [merge consistency](recovery.md#agent-merge).

## What the user sees

[First contact](../../talos-app/web/src/pages/chat/AgentChatHome.tsx) and later messages go to the same fixed Primary. Keep the composer usable while work runs. Drive the [avatar](../../talos-app/web/src/features/agents/AgentSidebarRow.tsx) and header from current state. Prefer waiting for the user, then thinking, working and idle. Keep progress per request.

| Phase | Agents conversation |
| --- | --- |
| Thinking | Show a subtle pulsing indicator immediately on submission. Respect reduced motion. No streamed reasoning, model events or raw structured output |
| Answer | Show only the public answer. A simple question needs one Primary Turn and no Work |
| Delegated | Show one concise handoff after Service accepts it. Distinguish queued from running. Group parallel recipients and replace the progress line as milestones change |
| Waiting | Show the responsible Agent and a short question or approval link. Resolve the exact pending action on its original surface |
| Finished | Replace transient progress with the outcome, relevant files and exceptions. A failed or stopped task reports its actual disposition. No expandable thought process or tool trace |

Keep one final answer per user request. Derive progress from confirmed events. Keep a small clickable peer reference in the conversation after completion. Open the shared request, questions, progress and answers in a read-only exchange with a back action. Never reveal internal Work briefs, raw model decisions or tool output. Show controls in [Activity](../../talos-app/web/src/features/agents/AgentDetails.tsx) and shared outputs in the [Library](../../talos-app/web/src/features/files/FileLibrary.tsx). Peer input remains attributed in Primary history and never appears as a user message. Show the same public result after reconnect.

### Work Sessions

In Agent details, list the Agent's own Work Sessions, including completed and inherited ones, newest activity first. Use the existing `sessions.list` cursor with `kind: "work"`, `nodeId` and `boundAgentId`. Verify ownership on the selected Computer. Use the public topic supplied by Primary on assignment when a Session has no title. Never derive it from the private objective. Show only a title, last activity and running or idle state. Keep Work transcripts private and exclude child Sessions and Provider background tasks. Ordinary Session lists remain unchanged.

### Routines

Keep global [Automation](../../talos-app/web/src/pages/automation/AutomationPage.tsx) intact, including all authorized Sessions and built-in jobs. Add **Activity · Routines · Work · Library** to each Agent's details. Routines is the filtered Goal and Loop view of that Agent's fixed Primary. Both features are optional. Sending a message or opening Work never activates either.

- Reuse [automation.list](../../talos-rs/crates/orchestration/service/src/automation/goals_facade.rs) with the verified `conversationSessionId` for unfinished and ended items, including stopped Loops. Reuse [list rows](../../talos-app/web/src/features/automation/AutomationListRow.tsx), [controls](../../talos-app/web/src/features/automation/AutomationTaskControls.tsx), [editing](../../talos-app/web/src/features/automation/AutomationEditDialog.tsx) and shared cache invalidation. Scope pages by Computer, Session and filter. Never fall back to the global list when the Session is absent.
- Show an empty state before first contact. On explicit creation reuse fixed Session initialization without a synthetic chat Turn. Support the existing Goal budget and Loop schedules, busy and conflict feedback, and [optional activation](outcome-rules.md#goal-and-loop). Mutations in either view refresh both. A global link to a Primary opens that Agent.
- In Agent chat hide automation rows and queued Loop placeholders above the [composer](../../talos-app/web/src/features/chat/components/WaitingMessages.tsx). Preserve user queue rows, ordering and controls. Scope by Agent destination before first contact and by Primary kind thereafter, including deep links. Keep explicit shortcuts for triggering or opening Routines. Preserve ordinary chat behavior. No new Routine records or API.

## Session kind

Extend the existing [`SessionKind`](../../talos-rs/crates/common/types/src/session.rs). Restore `sessions.kind` as the authoritative value. Service assigns it once at creation from the trusted entry point and binding. Users select an Agent or task. Neither a client nor a model can select or change the kind.

| SessionKind | Stored and wire value | Root behavior |
| --- | --- | --- |
| `Standard` | `standard` | Ordinary Session with or without a project. Keep existing behavior and [#292](communication.md) |
| `Primary` | `primary` | Each Personal Agent's fixed Primary conversation. [Short coordination Turns](events.md#decision-contract), attachments, history and supported automation. No project binding |
| `Work` | `work` | Private execution Session for one Work. Use its owner's Harness, approved scope, execution policy and history |

`SessionTreeIdentity::Primary` identifies a root of any kind. Standard and Work may use [Subagents](modules.md#subagent-calls) when supported. Primary cannot spawn children. Existing children keep their tree identity and inherit the root’s kind and restrictions. Only the bound roots can dispatch Primary actions or settle Work.

### Storage and compatibility

Persist kind once. Keep [SessionBinding](../../talos-rs/crates/orchestration/store/src/session/types.rs) and full reads consistent through [one root lookup](recovery.md#root-binding). Kind chooses behavior, `providerKind` chooses the implementation and `boundAgentId` selects the instance through [ProviderInstanceKey](../../talos-rs/crates/agent/core/src/lib.rs). Primary and Work share the Agent's instance with separate Session handles. Preserve ingress metadata and [upgrade existing roots](recovery.md#session-kind-and-upgrade).

Return the stored kind in `SessionInfo` and update schemas and clients together. Preserve [fork](../../talos-rs/crates/orchestration/service/src/sessions/fork.rs) and [checkout](../../talos-rs/crates/orchestration/service/src/workspace/worktree/git_checkout.rs) restrictions. [AgentWorkItem](../../talos-rs/crates/common/types/src/session.rs) continues to describe Provider background activity. Use the same [Service entry](../../talos-rs/crates/orchestration/service/src/turns/start.rs) across clients.

## Provider parity

Run each Turn with its owner's configured [Provider and model](../../talos-rs/crates/common/types/src/agent.rs), honoring the Provider default when unset. Both Kernel and ACP use the same [Harness execution path](modules.md#execution-boundary), usage accounting and the same structured Primary result. No auxiliary planner, Kernel-only routing model or disposable decision Session.

- **Kernel.** Restrict both [tool definitions and execution](../../talos-rs/crates/agent/provider-kernel/src/provider.rs) for Primary. Keep full policy-controlled tools in Work.
- **ACP.** Use the normal Session prompt with the same allowed actions. Disable native execution where supported, omit user MCP servers, select restrictive modes when available and deny execution permission requests. Never approve Shell text by parsing a CLI command. Where no safe read-only integration exists, use Service-supplied context. [Native controls vary](../docs-001-acp-capability-matrix/design.md). With no enforceable switch, instruct the model explicitly, disclose best-effort isolation and reject observed violations. A prompt cannot prevent an unreported native side effect.
- **Lifetime.** Use the trusted kind when [opening or resuming](../../talos-rs/crates/agent/harness/src/invocation/session_cache.rs). Reuse the [ACP connection](../../talos-rs/crates/agent/provider-acp/src/lib.rs) when restrictions are Session-scoped. For process-wide settings, lazily separate restricted Primary from execution connections within the same Provider instance. Resolve capabilities, dynamic input and permission requests on the serving connection. Never fall back to a permissive process. Drain responders before teardown.
- **Restore.** Resume the saved native binding only within the same policy. Persist the applied policy with the [native ACP binding](../../talos-rs/crates/agent/provider-acp/src/binding.rs). A missing or incompatible policy cannot authorize a Primary resume. Preserve existing Standard behavior. Never inject duplicate history on success. If resume is unavailable, preserve Talos history and show the limitation. With explicit consent, seed a fresh native context on the same Primary from bounded visible history. Never silently replace a Work Session or replay its commands.

## Contracts

1. [Ordinary Session communication](communication.md)
2. [Primary Turns, actions and dispatch](events.md)
3. [Outcomes, history and automation](outcome-rules.md)
4. [Persistence, recovery and verification](recovery.md)
