# Mobile product and engineering standard

Applies to iOS, Android and HarmonyOS. This is the shared review checklist.
A row defines the behavior to verify when that feature ships. Delivery order
and unresolved dependencies are in [feat-075](../spec/feat-075-talos-mobile/design.md).

## Interaction and ownership

Use the [approved study](../docs/prototypes/talos-mobile/README.md) as the
visual reference. Preserve information hierarchy, action meaning and recovery
paths across platforms. Use native navigation, keyboard, back and dismissal
behavior. Do not ship the prototype's phone frame, simulated status bar or
scenario controls.

| ID | Surface | Acceptance case |
| --- | --- | --- |
| M01 | First launch | Start Cloud authorization, return to the app and check status. Cover pending, cancellation, expiry, denial, lost connectivity and account switch. A return from the browser never proves login. |
| M02 | Computer directory | With no registration, explain how to sign in to Desktop with the same account and refresh. An offline Computer offers wake, connectivity and Desktop guidance plus another Computer. A service outage preserves identity and offers retry. No false online state. |
| M03 | Navigation | Avatar opens the user's account. Use the monochrome Talos portrait for the app and Talos replies. Keep accessible icon-only Home, Agents and grid actions. The grid dismisses to its source. Back from a detail restores list position, filters and search. |
| M04 | Home | Show ordinary and Project Sessions, search and filters for needs-input and in-progress work. A waiting action outranks a running indicator. Show owner in the combined view. A create action there selects one online Computer. Never send to all. |
| M05 | Drafts | Start a Project draft with a file, change Computer or scope, then return. Restore the original draft only in its original scope. A rejection retains it. An acknowledgement after navigation neither steals focus nor erases newer edits. |
| M06 | Composer | Add a photo, a document or a compatible existing file. Show removable items, progress, cancellation and per-item retry. Text or a valid file permits a normal send. Goal and Loop require task text. A file-only send must have a readable history label. |
| M07 | Model and access | Group model and supported effort choices in one sheet. Hide unsupported controls. Show the effective permission mode separately. Full access needs explicit confirmation naming Computer and Session, including when a reset would grant it. Keep a visible text warning until the effective mode changes. |
| M08 | Live Session | Follow streamed text, open tool details and stop the current Turn. Keep the draft visible on reconnect. Leaving the screen, locking the phone and interrupting a Turn are distinct actions. Queue and steering follow the owning Computer's policy. |
| M09 | User actions | Show the actual command or request, target, working directory and impact when supplied. Show only allowed responses. Opening, dismissing or receiving a notification makes no decision. Resolve on another client while open and verify the stale buttons disappear. |
| M10 | Activity | Put active Subagents, Goal or Loop above the input. Count active children. List completed children separately and open read-only execution details. Dismiss to the same draft. An unfinished Goal excludes Loops. Multiple Loops have separate controls. Stopping a Loop cancels future rounds only. |
| M11 | Agents | Open Teams, then leader and members, then the member's own conversation when supported. Keep user messages on the right in a distinct color. In personal chat, Agent replies stay left. Show internal deliveries as receipts with separate recipient targets. In a read-only exchange, show the source member on the left and the selected peer on the right, with a name and avatar per group. Reserve the user bubble color for human messages. Return to the original scroll anchor. Never infer recipients from text. |
| M11a | Live member avatars | On a second client start work for a previously idle member. A visible roster must discover the change without reopening. A failed read is not an idle observation. Only show retrying during recovery. Verify [Primary outcomes](../sdk/contracts/primary-outcomes.json) from history on both clients. Animate a fresh transition once, never the loaded baseline. Stopping, delegating and blank replies are silent. A reply with just a file counts as delivery. |
| M11b | Primary conversation | Send a request, let it hand off, then ask another question. Show the public acknowledgement once and release the composer. Deliver the result in the original conversation without clearing a newer draft, approval or stop target. Keep the idle foreground subscription alive. Stop only a known foreground turn from the composer. In activity, stop a request or just one branch, including work older than the loaded history. Verify duplicate delivery, reconnect, reverse completion order and a failed stop. |
| M12 | Project and Files | Show the owner and host directory. Validate a directory on the Computer before adding it. Rename by ID. A file reference must retain the server file ID and scope through preview and send. Never substitute a phone path or a filename for access. |
| M13 | Plugins and Memory | Only eligible installed plugins have enable and disable controls. Read Skill and MCP details without exposing credentials. Memory search respects workspace and date. Empty, restricted and failed reads are distinguishable. |
| M14 | Automation | The grid and Session reflect the same state. A task opens its source Session on the correct Computer. Pause and resume Goals, confirm a Loop stop and refresh after a concurrent change. Built-in jobs use their own controls. |
| M15 | Profile and usage | The avatar and grid lead to the same settings. Changing the usage Computer leaves chat ownership unchanged. Use the host's dates and availability flags. Do not invent a model split for a selected day, treat missing data as zero or add cached tokens twice. |
| M16 | Logout | Invalidate pending work and clear account-local data even if the service is unavailable. Login as another user with identical resource IDs must reveal none of the previous account's content. Computer execution continues. |

## Agent Provider and model selection

| ID | Context | Acceptance case |
| --- | --- | --- |
| M17 | New ordinary or Project Session | Open the model sheet and select an available Agent Provider. Switch from one with explicit high effort and full access. Keep text and files, clear selection and access overrides, revalidate capabilities. No stale catalog can enable Send. |
| M18 | Existing conversation | Show the bound Provider as read-only, including through the overflow menu. Only supported model and effort changes are actionable. A changed model never changes Provider or retroactively changes the Agent default. |
| M19 | New Team member | Preselect the current team, Talos and the Provider default model. A name suffices. On changing Provider preserve name and team. A model is optional. Creation binds the Computer and Provider. A later edit may change the default model only where supported. |

## Settings boundaries

| Setting | Owner and write rule |
| --- | --- |
| Appearance | Phone. Follow system, light or dark. Apply immediately without reconstructing navigation or losing text. |
| Alerts for input and completion | Account on this phone, subject to OS authorization and a supported delivery service. Ask only on opt-in. Reflect denied permission and offer system settings. Hide unavailable remote delivery. |
| Follow-up policy | Selected Computer. Read and update `sessionMessageSendPolicy` only with configuration rights. Keep the previous server value until confirmed. |
| Personalization | Selected Computer and workspace. Read the supported identity document. Editing stays on Desktop. |
| Usage | Selected Computer. Aggregate only covered daily buckets. Label partial periods and keep server-wide model totals separate from a filtered chart. |
| Model, reasoning and access | Draft until first admission, then Session. Never seed a different draft from a Session's elevated access. |
| Connection and account | Service origin and verified user. The device picker changes viewing scope only. Never expose provider keys, enrollment secrets or login responses. |

## Engineering and review

- Keep views declarative. Route gestures to typed feature actions. Isolate
  transport, credentials, persistence and retry rules behind testable SDK
  interfaces. Keep network work and large transcript decoding off the UI thread.
- Use stable resource identities. Cancel subscriptions and invalidate late
  results on owner changes. Local optimistic UI must distinguish pending,
  accepted, failed and unknown outcomes. Confirm sensitive writes from server state.
- Localize strings and plural forms. Test long names, CJK composition, text
  scaling, selection, multiline input and keyboard insets. Preserve scroll
  position while reading older messages. Announce meaningful status changes
  once, never every streamed token.
- Use platform touch-target conventions, accessible names, focus return,
  selected and disabled semantics. Never depend on color alone. Test light,
  dark, reduced motion, small screens, large text and a screen reader.
- Keep tokens and sensitive payloads out of logs, analytics, push payloads,
  crash reports and application-switcher snapshots. Use synthetic fixtures.
  Never treat rendered Markdown, file content or model output as a trusted
  control or an automatic deep link.
- Each shipped flow needs a happy path, unavailable or denied state, recovery
  after interruption and a cross-account or cross-Computer test where applicable.
  Record unsupported capabilities as gaps. Do not present a successful mock as
  a device or service test.
