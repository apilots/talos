# iOS architecture

Read the [mobile standard](../STANDARD.md) and [wire contract](../contracts/README.md)
before extending a flow. [Package.swift](Package.swift) defines the build graph.
The `Features` product lets the app link several targets together. Each target
has its own imports and access control.

The [Swift SDK](../../sdk/swift/README.md) owns the first three targets in the
table below in its own Swift package. The remaining nine targets belong to
the mobile client. Only the app composition root and integration tests
import the concrete SDK. Feature targets consume TalosModels protocols.

## Ownership

[TalosApp](Talos/TalosApp.swift) is the composition root. It creates the HTTP
client, Keychain vault and account coordinator. For a verified account and
selected Computer it injects a scoped Gateway client and draft store into Home.
The app owns concrete service construction. Feature views receive data, actions
or a store. They never read a token from Keychain or construct HTTP requests.

| Target | Direct package dependencies | Responsibility |
| --- | --- | --- |
| [TalosModels](../../sdk/swift/Sources/TalosModels) | None | Values, errors and service protocols shared by the SDK and features |
| [TalosWire](../../sdk/swift/Sources/TalosWire) | TalosModels | Generated Gateway request, result and notification types |
| [TalosSDK](../../sdk/swift/Sources/TalosSDK) | TalosModels, TalosWire | Browser grant, directory, scoped requests, wire decoding, event streams and input submission |
| [SessionStorage](Sources/SessionStorage) | TalosModels | Local drafts, pending sends, atomic writes, protection, invalidation and cleanup |
| [TalosUI](Sources/TalosUI) | None | Shared presentation including the Talos portrait and primary action |
| [AccountFeature](Sources/Features/Account) | TalosModels, TalosUI | Login, Computer selection, account sheet and foreground verification |
| [ProjectsFeature](Sources/Features/Projects) | TalosModels, TalosUI | Project directory validation, creation, rename, search and detail with injected Session rows and destinations |
| [ExecutionFeature](Sources/Features/Execution) | TalosModels, TalosUI, MarkdownUI (iOS) | Markdown replies and previews, ordered transcript, tool activity, disclosure and bounded output |
| [ApprovalsFeature](Sources/Features/Approvals) | TalosModels, TalosUI | Pending request, choice validation, confirmation and reconciliation |
| [SubagentsFeature](Sources/Features/Subagents) | TalosModels, TalosUI | Child activity grouping and selection |
| [AutomationFeature](Sources/Features/Automation) | TalosModels, TalosUI | Session task tray, per-Computer lists, pause, resume and stop |
| [WorkspaceFeature](Sources/Features/Workspace) | TalosModels, TalosUI | Installed plugins, skills, MCP and memory browser |
| [AgentsFeature](Sources/Features/Agents) | TalosModels, TalosUI, [AvatarAssets](../shared/agent-avatar) for shared artwork and motion data | Team directory, members, provider defaults and membership changes |
| [SessionsFeature](Sources/Features/Sessions) | TalosModels, SessionStorage, TalosUI, ProjectsFeature, ExecutionFeature, ApprovalsFeature, AutomationFeature, SubagentsFeature, WorkspaceFeature, AgentsFeature | Home, Project routing, list and conversation state, composer and feature composition |

## Components and state

- `AgentTeamsHome` injects a Computer-bound `AgentTeamServing` service and a
  destination builder into `TeamListView`. `TeamStore` scopes responses to the
  selected Computer and rejects stale refreshes. `TeamChatView` verifies the
  bound Agent and reuses `ConversationStore` for history, events and decisions.
  New primary messages use `agent/send`. Only a server-issued receipt supplies
  the request ID for the exchange view. Drafts and activity stay on the owner.

- `AccountRoot` receives a workspace builder. `AccountDestination` exposes the
  verified context and callbacks. Account flow does not import Sessions.
- `SessionListStore` owns list state. `SessionScope` carries the selected service,
  scoped drafts and account recovery callbacks. Project detail receives its
  rows from Sessions, so both entry points open the same conversation.
- `ConversationStore` owns the active Turn, history, stream and send lifecycle.
  `SessionConversationView` composes the transcript, pending request, child tray
  and `SessionComposer`. Keep visual state such as a disclosure local to its view.
- `SubagentStore` only retrieves the roster. `ChildNavigation` presents
  `SessionConversationView` at medium and large detents with a separate
  `ConversationStore` bound to the selected child. Both routes share history
  and SSE recovery. Delegated Subagent detail cannot submit, stop or approve work.
- `SideChats` observes the authenticated Side directory for one root and history
  generation. The sheet owns an independent `ConversationStore`. `SideChatServing`
  routes submissions through the root and verifies the returned child ID.
  The child owns its event stream, queue, decisions and exact interrupt target.
  Side drafts have their own directory within the current Project and Computer.
- Keep a component in its owning feature while its vocabulary is specific to
  that feature. Move reusable presentation without business dependencies to
  TalosUI. Prefer internal access, use `package` for cross-target contracts,
  and make only app-facing APIs public.

## State transitions to preserve

1. Bind each request to the verified user and Computer. Treat Project as
   additional destination context. Invalidate stale work when the scope
   changes. Backgrounding ends observation while the remote Turn continues.
   Verify the account on return before reading Session state.
2. Keep a new draft separate from existing Sessions and from other Projects.
   Record pending sends before dispatch and reuse the request ID after an
   uncertain response. Clear the matching record on acknowledgement. Never
   include tokens in drafts, errors, previews or fixtures.
3. Restore history and the active snapshot before resuming the event stream.
   Execution previews are private even after filtering. Do not expose internal
   reasoning or raw transport errors.
4. Render the choices offered by the current action. Confirm explicitly,
   recheck the Turn and action before sending, then reconcile with the server.
   Acknowledgement does not imply completion. Refresh after an uncertain
   response without replaying the decision. Leave unsupported inputs on Desktop.
5. A selected Goal or Loop is draft state. Resolve its System Skill on send.
   Keep the resolved input and request ID across interruption. A paused Goal
   still blocks new tasks. Stopping one Loop leaves its current Turn running.
   Resolve the source Session and Project before navigating from a task.

## Extending a flow

1. Check the Gateway contract and add a focused TalosModels protocol or value only
   when needed. Keep DTOs in TalosWire and adapters in TalosSDK. Test HTTP bodies,
   errors and stream fixtures in [SDKTests](../../sdk/swift/Tests/SDKTests).
2. Give state transitions one owner. Inject the narrowest service needed.
   Test cancellation, scope changes, unavailable data and recovery in
   [FeatureTests](Tests/FeatureTests). Keep fake implementations in tests.
3. Compose views at the nearest shared parent. Add a target for an independent
   responsibility. Update the manifest and [dependency rules](scripts/check_architecture.py)
   together and explain the new edge here.
4. Exercise the user journey through the real SDK with synthetic responses in
   [IntegrationTests](Tests/IntegrationTests). Check platform-specific behavior
   in [TalosTests](TalosTests) and the simulator using the [verification steps](README.md#verification).

Run `mobile/ios/scripts/test.sh` from the repository root. It checks production
target dependencies and source imports, including iOS-only files, before running
Swift tests. The import check cannot validate data flow or type-check SwiftUI.
Review those boundaries and build the shared Talos scheme in Xcode.
