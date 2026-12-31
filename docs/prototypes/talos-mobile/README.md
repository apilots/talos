# Talos Mobile V8

This is the approved interaction and visual baseline for Talos Mobile. All scenarios below belong to V8. The baseline is `origin/main` at
`7a14390cf`. The proposed team behavior follows the [#295 draft](https://github.com/apilots/talos/issues/295)
reviewed at `codex/agent-work-295:56f727f36`, with the Team creation flow checked at `e90739ba0`. This study makes no changes to product contracts.

Open [index.html](index.html) directly. No installation or network access is needed.
On desktop, the scenarios show independent examples. Pick a scenario or reset
to restore the sample data. Phone-sized windows start at sign-in. Append `#home` for a signed-in sample.
Nothing is sent, executed or saved to disk.

## Provider binding and composer

Use `#provider` for new Project Session → available Agent Providers → locked
Session detail. Use `#agent` to create a team member. The two entry points share
the current Computer's Provider catalog and the same model and reasoning picker.
Talos is the initial Provider. Following the default leaves the model unset.

- New ordinary and Project drafts allow Provider selection. A change clears
  model, reasoning and access overrides. The text and attachments remain.
  Existing conversations show a fixed Provider. A Session model change is
  independent from the default saved on an Agent.
- In a Team, press + and enter a name. Defaults suffice. Choosing another
  Provider leaves the team and name intact. The selected model initializes
  the member's conversation. See the [Web editor](../../../talos-app/web/src/features/agents/AgentEditorDialog.tsx)
  and [draft picker](../../../talos-app/web/src/pages/chat/useSessionProviderDraft.tsx).
- Open `#composer` for add, model and reasoning controls. Select a local file
  to stage its name only. No file contents leave the device. The shield opens
  access choices. Simulated full access is confirmed separately and appears in
  the composer until reset. No permission is granted on a real Computer.

Provider artwork is [shared with Web](../../../talos-app/web/src/features/agents/assets/README.md).
Models, supported access modes and availability are synthetic. See the
[mobile standard](../../../mobile/STANDARD.md) for production behavior.

## First launch and session activity

The sign-in board shows three starting points in the same journey.
Choose Talos Cloud sign-in to try an existing account, or account creation
to see an empty computer directory. The local authorization button stands
in for a successful browser callback. The progress view advances to computer
selection without requesting access to an account or device.

| Situation | Next action |
| --- | --- |
| New account | Sign in to Talos Desktop on the computer with the same account, then refresh |
| Offline computer | Wake the computer and check Desktop. Retry or select another computer |
| Connection failure | Retry the service connection without repeating sign-in |
| Expired or denied login | Open the sign-in help sheet and restart authorization |

The prototype simulates discovery and recovery after a refresh. The real app
must wait for server confirmation. See the Web [sign-in screen](../../../talos-app/web/src/pages/auth/AuthPage.tsx)
and [computer connection help](../../../talos-app/web/src/features/computers/ComputerConnectHelp.tsx).

Ordinary and project sessions show small buttons above the composer. The
[automation model](../../../talos-app/web/src/features/automation/model.ts)
and [mode rules](../../../spec/feat-053-session-goal-loop/design.md)
allow one unfinished Goal or multiple active Loops. Stopping a Loop affects
future rounds. The separate stop-execution control interrupts the current run.

The subagent count represents active child sessions. Open the list and then a
child to inspect commands and results. After all children finish, use the
conversation's overflow menu to review history. Child views are read-only and
preserve the parent draft. See [SubagentsPanel](../../../talos-app/web/src/app/layouts/SubagentsPanel.tsx)
and [useSubagents](../../../talos-app/web/src/features/chat/hooks/useSubagents.ts).

## Account and settings

Open the top-left initials from Home or Agents. The grid's Settings shortcut
leads to the same preferences. Back follows the entry path. On desktop the
account board shows the profile, usage details and preferences side by side.

| Web reference | Phone interaction | Scope |
| --- | --- | --- |
| [Account menu](../../../talos-app/web/src/widgets/sidebar/SidebarAccountMenu.tsx) | Show identity, online devices and service status. Confirm sign-out | Signed-in demo user |
| [Profile](../../../talos-app/web/src/features/settings/components/SettingsProfileSection.tsx) | A seven-day total opens an interactive daily or weekly chart, model split and cache reads | One computer, independently selectable from the current conversation |
| [Appearance](../../../talos-app/web/src/features/settings/components/SettingsAppearanceSection.tsx) | Preview light, dark and system appearance. Separate requests for input from task completions | Phone. Following the system and the two alert categories are mobile proposals |
| [Follow-ups](../../../talos-app/web/src/features/settings/components/SettingsComposerSection.tsx) | Queue the next message or steer the current run. Try it in the active CI session | Selected computer |
| [Personalization](../../../talos-app/web/src/features/settings/components/SettingsPersonalizationSection.tsx) | Inspect a read-only identity instruction. Access memory from the grid | Selected workspace |

The example is Chinese-only. Provider keys, server configuration, MCP server
setup, editing workspace documents and long-range analytics remain on desktop.
Usage and account details are synthetic. Notification switches do not register
for push or request OS permissions. Theme changes affect all phones on the
preview board. Other controls affect only the phone being used.

## Tools and delivery links

The grid opens one device-scoped tool at a time. In the combined view, first
pick the computer that owns the action. Going back restores the grid. Search
terms and the selected filter survive a round trip to a detail page.

| Web capability reviewed | In this phone study | Left on desktop |
| --- | --- | --- |
| [Projects](../../../talos-app/web/src/features/projects) | Search, add a host directory, rename a project, resume or start a scoped chat | Removing a project, repository setup |
| [Files](../../../talos-app/web/src/features/files) | Search, preview and insert an @ reference in an existing or new chat | Uploads, metadata, deletion |
| [Plugins](../../../talos-app/web/src/features/plugins) | Browse installed plugins and MCP, inspect local skills, toggle installed plugins | Marketplace configuration, installs, updates, removal |
| [Memory](../../../talos-app/web/src/features/memory) | Search content, filter entries by type, open a day for context | Graph navigation and editing complete Dream Memory documents with metadata |
| [Automation](../../../talos-app/web/src/features/automation) | Open the source session, pause or resume a Goal, stop a Loop, control built-in maintenance | Detailed schedules, budgets and advanced edits |
| [Devices](../../../talos-app/web/src/features/computers) | Select a computer, inspect service status and reconnect | Enrolling a new host |

The automation shortcut starts a new session draft. The demo uses a 30-minute
Loop interval. The task runs only in the simulation after sending the draft.
The names, file contents, capabilities and times are examples.

### Message ownership

Blue right-aligned bubbles are reserved for the user's words. All agents speak
from the left, including agents acting on the user's behalf. A centered delivery
line groups recipients but gives each an independent target. Selecting one
opens a read-only two-agent exchange, scrolls to that delivery and highlights it.
Multiple sends to the same recipient use different anchors. The activity sheet
shows routes and times only. No incoming peer message body appears in the main
conversation. Direct contact opens the peer's personal conversation separately.

## Session and task examples

Use the account initials to open the profile and connection settings. The Talos
portrait identifies the app and its assistant. The two types of conversation
share the composer but differ in how a request is inspected and resolved.

| Example | First view | Drill down | Response |
| --- | --- | --- | --- |
| CI failure | Running session with the current step open | Expand a step to inspect its command, output or edit | Stop only this run |
| Login page | Project session with a permission request | Check the host, working directory, command and impact | Allow once or deny |
| Meeting notes | Ordinary session with a missing owner | Pick how to handle the unassigned item | Inspect the revised task list |
| Mobile layout | Milo reports a handoff to Nova | Nova's activity shows Kai's review. The task opens separately | Decide once on Nova's task, then return to the updated conversation |

The people button in the agent composer lists teammates on this computer.
Open a member's own conversation or write an explicit message for the current
assistant to forward. The demo simulates a receipt for each selected member. It does not expose other conversations
or tool traces. An approval cannot be resolved from an activity summary.
The three phones on each desktop board are independent starting points. Follow
the action within one phone to see its state change. Demo approvals immediately
show a scripted outcome. Real execution would need a separate status update.

## Navigation and appearance

The study opens in dark mode. Toggle appearance in the desktop toolbar or in
More → Settings on the phone. The switch keeps the current task and draft.
The bottom-left controls use accessible names for Home, Agents and More.
The grid opens six tools and a settings shortcut above the current list.
The separate compose button starts an ordinary chat on the selected computer.
Project lists use a scoped compose action instead.

## Jobs and destinations

| Intent | First destination | Next action | Context to keep visible |
| --- | --- | --- | --- |
| Ask a familiar assistant | Agents | Choose a team and open its leader or any member | Recipient, computer, latest public reply |
| Check delegated work | Agents → member | Check activity and open the responsible task | Owner, current request and outcome |
| Ask a one-off question | Home → new | Start an ordinary conversation | Computer, no project |
| Continue project work | Home → project | Resume a thread or create one in place | Computer, project, session title |
| Unblock a request | Row showing a pending decision | Inspect scope in its originating conversation and decide | Action, recipient, target, consequences |
| Resolve connection trouble | Computer selector | Check service and computer separately | Account, endpoint, selected computer |

## Navigation

```text
Talos Cloud sign-in → Connections → authorized computer
  Home
    Frequent projects → project history → resume or start with that project
    Recent sessions → all / ordinary / project / needs input / running
    New session → ordinary by default → optional project before sending
    Session detail → messages, actions, attachments and results
  Agents
    Team list → members with the leader first → personal agent
      Fixed conversation → request → outcome or decision
      Agent details → activity / routines / library
    Create agent in a team
  More (grid)
    Projects / Files / Plugins / Memory / Automation
    Computers and Connections / Settings
  Shared controls
    Account / device scope / search / Home filters
```

Home and Agents keep their own lists. More opens a temporary sheet. Close it to
resume the current view. New project sessions inherit their originating project.
Switching a computer or a team changes the list. It must never redirect a draft,
a pending approval or an open conversation.

## Device scope

The top-left selector offers a combined view and individual computers. Search the
list by name. Offline entries explain how to reconnect. The service status opens
separately via `connections.talos.love` at the bottom of the sheet.

On one computer, Home shows frequent projects above recent chats. Across computers,
each row shows the computer and project or ordinary session label. Opening an item
preserves its owner. Starting a new chat from the combined view requires choosing
an online computer first. Returning to the list restores the combined view.

## Capability inventory

| Area | Prioritize on a phone | Secondary or later |
| --- | --- | --- |
| Account and connection | Cloud sign-in, directory, active host, offline guidance, retry | Host enrollment on Desktop, diagnostics, registration management |
| Personal agents | Team list, leader, direct message, creation, latest state, follow-up | Full editor, provider setup, move, merge, leadership changes |
| Agent work (proposed) | Waiting, running, outcome, attributed activity, files, routine status | Schedule and goal editing, detailed work management |
| Sessions | Search, recent conversations, project groups, create and resume | Pin, rename, remove, project setup and worktree controls |
| Conversation | Choose provider on creation, send files, inspect results, manage access, stop, retain draft | Advanced provider configuration, raw trajectories |
| Other desktop tools | Open relevant files and activity from their owner | Full management for files, automation, memory, plugins, remote desktop and settings |

The inventory describes product scope. This prototype demonstrates session navigation,
filtering, creation, local drafts, a sample response, an approval, stopping a run,
team navigation, device switching and recovery. Agent routines and agent libraries are partial previews. The sample model picker and attachment
do not contact a provider or read a file.

Project and ordinary chats share a Session model. A personal agent has one fixed
conversation and no project picker. Delegated Work stays out of the ordinary list.
Keep the main conversation available while work runs. A request for input takes
precedence over general progress. Opening a decision never approves it.

## Reference observations

| Observed pattern | Application to Talos |
| --- | --- |
| [Codex project picker and composer](https://developers.openai.com/blog/mastering-codex-remote-for-engineering) separate frequent projects from recent conversations and reveal context when composing. | Limit Home to three project shortcuts. Show computer and project for each conversation. |
| [Antigravity Mobile](https://antigravity.google/docs/mobile/overview/) groups by project or state and filters work requiring input. | Offer one filter on recent sessions and show a text label for pending decisions. |
| [Cue](https://cue.im/) and its [guide](https://help.cue.im/en/articles/17212554-what-is-cue-and-how-do-i-get-started) use distinct identities and ongoing conversations. | Recognizable avatars, a short role and a useful last line for each assistant. |
| [Cursor Mobile](https://cursor.com/mobile) pairs a task with its repository and state. | Put context next to the task, especially when waiting for input. |
| [ChatGPT mobile](https://help.openai.com/en/articles/20001723-using-the-new-experience-in-the-chatgpt-mobile-app) provides project shortcuts and recent chats. | Keep projects directly accessible from Home, even for a long history. |
| [Codex mobile](https://openai.com/index/work-with-codex-from-anywhere/) and [Claude Code Remote Control](https://code.claude.com/docs/en/remote-control) continue work running on another machine. | Display the execution host, preserve the original thread and show a recovery path. |
| [Tailscale iOS](https://tailscale.com/blog/reimagining-tailscale-for-ios) separates machine details from everyday use. [GitHub Mobile](https://github.blog/changelog/2025-09-15-github-mobile-now-supports-ios-26-with-refined-visuals-and-smoother-navigation/) keeps frequent actions near the bottom. | Use a connection sheet, reachable navigation and [44-point touch targets](https://developer.apple.com/design/human-interface-guidelines/buttons). |

## Repository anchors

- [Personal agents](../../../spec/feat-064-personal-agents/design.md) and [Agent Work](../../../spec/feat-067-agent-work/design.md)
- [Session process header](../../../talos-app/web/src/widgets/message-list/TimelineProcessHeader.tsx) and [user actions](../../../talos-app/web/src/features/chat/components/user-action/UserActionPanel.tsx)
- [Web routes](../../../talos-app/web/src/app/router.tsx), [sidebar](../../../talos-app/web/src/widgets/sidebar) and [composer](../../../talos-app/web/src/features/chat/components)
- [Computer selection](../../../talos-app/web/src/features/computers) and [hosted endpoint](../../../deploy/TALOS_CLOUD_DEPLOY.md)
