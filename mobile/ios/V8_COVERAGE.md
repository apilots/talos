# iOS V8 coverage and acceptance

Review of the iPhone and iPad project based on `77e7f3650`, including local changes. The [approved V8 study](../../docs/prototypes/talos-mobile/README.md) and [mobile standard](../STANDARD.md) define the target. This is an implementation snapshot. Row counts do not measure release readiness.

| Evidence | Interpretation |
| --- | --- |
| Live path | The main operation was exercised through Connections on a dedicated simulator or physical iPhone. Further actions or gestures in the row may need verification. |
| Partial verification | An implemented flow has real or simulated coverage, but a required branch still lacks evidence. |
| Implemented | Native behavior exists. Verify the full path, including platform actions and failures. |
| Partial | An interaction, data source or return path differs from V8. |
| Missing | The iOS entry or operation is absent. An SDK method alone does not close a row. |
| Preview | Read-only UI with example data. |
| Dependency | Needs a delivery contract, product definition or release decision. |

The [core probe](TalosTests/LiveConnectionsTests.swift) and [activity probe](TalosTests/LiveActivityChecks.swift) use an isolated Computer. The host approves the device code. Separate [navigation tests](TalosUITests/NavigationTests.swift) exercise the dock, language, search, foreground recovery, conversation controls, accessibility and Safari handoff. They reopen and cancel registration without creating an account. The activity probe opens the production conversation and drives the presentation state. It checks child SSE completion in the same view model as the half-sheet. [Review tests](TalosTests/ReviewTests.swift) cover example states. The file probe stages a compatible attachment separately when the live model cannot receive it. MCP configuration checks do not establish server connectivity.

### Session gestures, inherited access and photo formats

Physical follow-up on an iPhone 18 Pro Max running iOS 27.2, using a separate QA bundle with passive keyboard and send action logging, plus an isolated Computer.

- **C07, C10** Started with an empty draft. Selected three numbered HEIC, PNG and JPEG samples in Photos, then sent a single new prompt. The Web SDK verified exactly one user text block, three image references, the JPEG, PNG and JPEG bytes, and DeepSeek V4.1 Flash's ordered answer (01, 02, 03). Returned to the list and reopened the same Session. Swiped both ways in the folded stack, opened the second image, visited all three pages in full screen and dismissed back to the second card.
- **Keyboard timing** On this device XCTest temporarily dismissed the software keyboard during text injection. A tap began with the send button at y=892 pt and ended at y=548 pt. No action reached the composer until a later tap, and history contained one submission. The test now waits for a stable, enabled and hittable button before tapping. Two subsequent single taps produced one history entry each, verified through the Web SDK. The production app does not delay or automatically repeat sends.
- **C05, H02, H03** The first UI run did not submit the text before the keyboard moved and left a draft. After allowing the keyboard to settle, a single tap sent the message with inherited full access. Verified edge navigation, pin, unpin, deletion cancellation and confirmed deletion on the temporary Computer.

- **R11, F02 · Session Artifacts** In a dedicated Simulator connected through public Connections to an isolated Computer, a DeepSeek Flash conversation accepted three image attachments. The acceptance runner then published three image files and one Markdown document through the real artifact API. The server returned four publications and exactly the original three uploads. In light and dark mode, All showed the Markdown document and two separate stacks of three photos. Generated and Uploads each showed only their own files. More opened Subagents and Swarm (empty for this session) and Artifacts. Verified image stacking, swipe from the first to the second photo, full-screen preview at the second photo, paging to the third, Markdown body and upload preview. Group ordering, duplicate IDs and day boundaries are unit tested. This run did not use a physical device.
- **H02, H03 · Session management** Long press now opens a read-only preview with rename, pin or unpin, and copy ID. A simulator fixture verified the preview, rename dialog and pin transition. Earlier dedicated Simulator runs in both appearances verified that short and fast left drags stayed on the list without revealing any actions. Tapping opened the conversation. The native More menu supported pinning, copying the ID, unpinning, opening model settings and deleting after confirmation. A leading-edge swipe returned to the list. Refresh preserved a single pinned row. Canceling deletion preserved the message. Confirming deletion returned to the empty list. The Web SDK independently observed the pin, unpin and deletion through public Connections in the light run. The isolated Server build from b47a05e11 has the same backend and SDK sources as main 29481e3fc. No archive or restore API is available. Physical device results predate this revision.
- **C05** With the Computer configured for full access, a new conversation submitted without an override or permission prompt and received the requested model response. An explicit increase in access still requires confirmation.
- **C07, C09** Five test images uploaded through the real Gateway and were read back and decoded. HEIC and AVIF became oriented JPEGs. JPEG, PNG and WebP kept their formats. XCUI selected an imported HEIC in Simulator Photos and verified the returned JPG attachment in the composer. All samples were test images.

### Queue and release checks on main 77e7f3650

The service image came from a clean archive of this revision. The iOS simulator
used public Connections with temporary Computers and the unmodified Gateway.
Rows without a new run retain their earlier evidence.

| ID | Observed | Remaining |
| --- | --- | --- |
| R09 | Ordinary and Project queues accepted three messages in order. Verified edit, move, recall, Session reopen, retained queue after interruption, selected start and dynamic input by ID. | Shared Primary behavior has store tests only. No standalone queue pause exists. |
| D02 | XCUI reopened and cancelled Safari. A separate real device-code request expired after 600 seconds, retried with a new ID and returned 401 after cancellation. Late credential revocation has regression coverage. | Independent denial requires a Cloud browser action. |
| D03 | An offline Computer was rejected and removed. Keychain isolation, update, deletion and protection attributes passed. Account changes and missing credentials now invalidate the previous selection. | Physical lock and recovery passed below. |
| C09 | Real CSV rejection, independent Markdown staging, cancellation before dispatch, corrected retry, draft removal and remote readback. The 50 percent cancellation race is a unit test. | Physical picker and retry passed below. Long outages return to the directory. |
| Q01 | Audited a large English login and compact Chinese workspace. Checked attachment failure layout and search state on the simulator. | Verify spoken VoiceOver focus on hardware. |
| Q03 | Opened an existing Session, created a same-scope draft, opened attachments and restored search after foregrounding. Reviewed the Desktop queue controls. | Main paths passed on iPhone. See the Simulator and Web origin checks below. |
| Q04 | Tested real login and logout using the current web client kind. | Cloud must confirm production mobile identity and credential policy. |
| S07 | No mobile push registration and revocation contract was found. Notifications remain hidden. | APNs delivery and revocation integration before permission testing. |

### Earlier isolated acceptance

The iOS worktree is based on `2c39b0b36`. The opt-in iOS probes use a separate server image built from that revision, public Connections and disposable simulator registrations. App-hosted renders and touch tests are distinguished below.

- **A03** Restored a Primary event stream, changed and read back effort with the bound Provider, checked unchanged member defaults, submitted an image and read its preview from history. Verified an image on first contact with an inherited model and a reply.
- **A05** Matched reciprocal exchanges for Nova and Echo by request and recipient, then verified the direct response belonged to the selected member.
- **A09** Verified Primary library metadata, unrelated file exclusion and cross-member denial. Created, read, stopped and rechecked a member Loop.
- **A08** Denied an out-of-workspace read on the delegated Work owner. Confirmed delegation cleanup and stale action invalidation in a second store on the same simulator.
- **C10** Verified restored single and mixed messages. XCUI tapped one photo, swiped the stack, opened the visible photo, verified both pages loaded and closed back to the same card.
- **T08** XCUI opened the Session pill, switched tasks, read the board and returned. Verified three completed members and exclusive pagination. XCUI also edited and reopened a pending plan, confirmed the new revision and observed cancellation during execution. SDK coverage includes pending cancellation.

The [control probe](TalosTests/AutomationControlAcceptance.swift) checks **T05** and **T06** with fresh Gateway reads. The commands scenario also compares completed Turn IDs. The [queue probe](TalosTests/ChatProbe.swift) checks **R09** with a pending approval. These actions extend existing live rows.

### Limits of the current Gateway contract

- Delegated Subagent execution stays read-only. Only a user-created Side chat can stop its own Turn from its sheet. Root interruption must not be used as a substitute.
- The Swarm owner decision accepts edits before confirmation. No Swarm stop command is exposed by the automation command resolver. A text request alone is not a cancellation receipt.
- Clearing a Goal or stopping a Loop removes it from the active list. This does not establish a terminal state for the current Turn. Queue deletion applies only before delivery.

85 of 89 main paths have live coverage. The remaining checks are S07, D02, Q01 and Q04. Review partial branches separately from main path status. Keep notifications hidden pending opt-in, registration, delivery, safe navigation and revocation.

### Physical iPhone acceptance · 2026-12-28

The iPhone 18 Pro Max ran iOS 27.2 and a development-signed test host with
a separate bundle ID and Keychain. The probe used a Cloud QA grant and the
isolated server built from 77e7f3650. No personal login or draft was used.

- **D03** Passed. On physical lock, protected data became unavailable and
  the credential read returned errSecInteractionNotAllowed (-25308).
  After unlock the stored credential matched. Foreground revalidation
  returned to the same available Computer and Session home.
- **C09** Selected documents from the system Files picker. Observed transfer
  progress and cancelled an in-flight upload. Retried a server-rejected
  Markdown file after correcting its encoding, confirmed it was attached
  and removed it. An eight-second network interruption on the isolated
  Computer still allowed completion. A thirty-second interruption returned
  the app to the directory. Neither interruption produced an inline retry.
- **R05** Three real file reads appeared as a single collapsed row. Expanded
  the group, opened a file step, inspected the input and result and collapsed
  both levels. Only consecutive uninspected successes are grouped. The SDK
  projects public AgentReasoning text and execution summaries separately
  at their original positions among message parts. Both start collapsed.
  A marker without public text has no disclosure.
  On a disposable simulator, a real DeepSeek Flash session reopened with
  two reasoning rows and two separate tool groups. Expanded public reasoning,
  ToolSearch guidance, numbered file reads, a diff, Grep and Bash output.
  Copied the command and verified the groups were closed on re-entry.
  SDK fixtures compare the live stream with replay across interleaved
  text, activity, compaction and public notices.
- **Q01** English large text passed name, hit region and clipping audits.
  Chinese large text passed name and hit region audits on the workspace.
  Language and appearance changes, a cold restart, keyboard entry and draft
  recovery passed. VoiceOver is off by request. Complete spoken order remains
  unverified.
- **Q03** The Web browser SDK started a Session, the iPhone replied, and the
  browser displayed that reply. After backgrounding and returning, the phone
  and the browser both showed the pending permission request. The browser
  SDK read back the denial after the iPhone confirmed it. Verified the Home
  and Agents tabs, workspace destinations, Computer selection, settings,
  search, draft recovery and foreground navigation.

### Simulator and hosted Web follow-up

- **H07, C01, C07** From Home the welcome screen and keyboard did not show
  a scope selector. The plus sheet replaced Goal with Loop and back. XCUI
  checked the single selected item, its alignment beside the model and
  removal without losing the draft. Unit tests reopened the draft after
  each change, including removal.

- **Q03** The local Vite preview sent its loopback Origin through the proxy.
  Connections rejected the posts before Gateway dispatch (empty 403, Vary
  Origin). Authenticated Chromium requests on the hosted Connections origin
  returned 200 for the same Computer, Session and bodies on message queue list,
  automation catalog and read, and browser read. No origin policy was changed.
- **R09** Compared Swift queue IDs, text and order against hosted browser API
  reads after edits from each client. Verified reordering, recall, addition and
  clearing. The Project Session retained pending inputs after interruption,
  started the selected item and steered the other into the active Turn.
- **T04–T06** Browser created and edited a Loop. iOS stopped it. iOS created
  and paused a Goal, browser edited it, iOS resumed it, browser paused it and
  iOS cleared it. An earlier pause raced a no-progress pause and returned
  conflict. Always re-read the current task before retrying.
- **R05, R07, R08** XCUI expanded a live Write, Glob and Read group, then opened
  one step. Separate sandbox checks backed out of an allow confirmation,
  denied a command and denied the next file request with the keyboard open.

### Previous physical device cleanup

The acceptance host exposed its own test documents to Files. The production
target does not include that fixture. The temporary QA login was revoked,
both test Computers were removed and the development build of the standard
target was installed and launched separately.

### Device handoff

The Debug iOS build targets arm64, iOS 17 or later, and iPhone and iPad
device families. The iPad simulator exercised the signed-out screen in both
orientations, large English text and Keychain isolation. These checks do not
cover multitasking, signed-in tablet workflows or physical device installation.

### Open checks by next action

- **D02, Q04, S07** · Verify a real denied grant separately from cancellation.
  Confirm the mobile client identity and expiry/revocation policy with Cloud.
  Keep notifications hidden pending opt-in, device registration, APNs
  delivery and revocation for input requests and completed tasks. On opening
  an alert revalidate the account, Computer and Session, refresh the pending
  state and never approve by opening. Test denied permissions and sign-out.
- **Q01** · Spoken focus order remains unverified. Leave VoiceOver Gestures
  off as requested.

### V8 visual follow-up

- [Account review](TalosTests/ReviewTests.swift) renders the native Profile, Usage and Settings stack in Chinese dark mode and English light mode with fixed reference data. Compare the spacing and charts separately from the live QA totals. A missing day is distinct from zero. With no observations the date card shows one empty state. Model and cache totals remain cumulative.
- [Navigation checks](TalosUITests/NavigationTests.swift) use Connections and an isolated Computer. They exercise language persistence, appearance, the Settings to Profile return path, daily and weekly periods, message policy and the read-only workspace document. The draft must survive returning from these pages. The phone group keeps Language. Notification preferences still depend on S07.
- [Workspace checks](TalosTests/WorkspaceAcceptance.swift) verify directory membership against the default Team on the same Computer. Plugin access denial in this run is enforced by the SDK. See the separate server check under F03.
- [Core checks](TalosTests/LiveConnectionsTests.swift) cover project and ordinary conversations, approval, execution, file previews, memory, plugin metadata and offline recovery. Service-driven screens and component renders do not establish hardware, VoiceOver or full gesture coverage.

[Transcript formatting tests](Tests/FeatureTests/Execution/AssistantTextTests.swift) cover the narrow-screen layout shared by ordinary and child sessions. The renderer stacks complete pipe tables under column labels and treats HTML line breaks as newlines. MarkdownUI renders prose and fenced code, with horizontal scrolling and a copy button for code. Incomplete and uneven tables fall back to the source layout.

### Earlier follow-up on eleven partial checks

- **F03** The iOS toggle and readback were supplemented by a local Swift SDK integration check. A different user received HTTP 403 permissionDenied. The owner still saw the plugin disabled, then enabled it and verified reconciliation.
- **R08** Real Gateway with a local ACP test process. The second Swift client allowed, rejected and cancelled three requests. The first client's stale decisions all failed, with no pending requests left. No third-party sign-in was used.
- **R03** The live pagination and SSE checks were supplemented with 24 deterministic turns in the production view. After fixing an 80 pt shift, XCUI measured the same row at 219 pt before and after pagination, streaming and foreground refresh.
- **C09** Cancelled a document transfer at 50% while others continued. With injected network loss one photo finished and retry restored both. Removal and picker cancellation left no residue. See the later hardware run above.
- **H02** Real search state checks plus production UI with 72 seeded sessions and 72 agents. The session and agent rows stayed at 322.33 pt and 328.33 pt across tab switches and return from a conversation.
- **C07** Live staging plus three passing XCUITests with a local upload fixture. Selected two photos and four documents, verified cancellation, and restored two existing files after app restart.
- **C02** The local Gateway listed five providers. Switched from Kernel to Antigravity (local ACP fixture), then unauthenticated Pi, then Kernel. Draft text and attachments survived and overrides reset. Verified the SDK distinguishes missing provider login from account expiry.
- **D03** Stopped and restarted the actual local Connections process. Foreground verification blocked work and retry restored the original computer. Replaced a missing offline symbol. The later hardware run covered protected reads while locked.
- **D02** Waited for a live login code to expire for ten minutes, foregrounded, retried for a new code and cancelled. Two real local users restored separate directories. Browser denial remains injected. Connections removes the pending record on cancellation, so cancellation cannot prove a separate denial response.
- **Q01** Enabled Reduce Motion in iOS Settings and checked UIAccessibility. Fixed approval scrolling and accessible service labels. The large type sign-in page passed description, hit-region and clipping audits. Spoken order remains unverified by request.
- **R11** A local Gateway preview read returned 200, the same preview returned 404 resourceNotFound after its full 15-minute lifetime, and a fresh preview for the same file returned 200. Explicitly closing a preview also invalidated it.

### Acceptance scope

- The core probe covers the ordinary and Project Session paths, file staging and preview, search, pending-action priority, model settings and workspace reads. The [workspace probe](TalosTests/WorkspaceProbe.swift) checks scoped drafts and Computer resources.
- The activities scenario covers parallel children, Goal and Loop controls and [queued input during approval](TalosTests/ChatProbe.swift). With two Computers it verifies policy isolation. The controls scenario separately verifies a live steering receipt, interruption, Goal resumption and maintenance pause and resume.
- The shared Session view uses an independent child identity, event cursor and retry lifecycle. Delegated Subagents have no composer or decision controls. Side chats have independent controls. Team conversations and Session children use separate entry points.
- For release, verify touch navigation, background and lock recovery, denial and cross-owner behavior on hardware. Record OS, locale, appearance and evidence per ID. Confirm the mobile push and login contracts (S07, Q04).  The live C10 run verified image-only and mixed messages and restored history on a compatible model.

Desktop-owned administration such as enrollment, destructive project removal, provider keys, marketplace installation, workspace document editing and advanced schedules stays outside this checklist. See the [delivery gates](../../spec/feat-075-talos-mobile/design.md).

## Profile and settings

[M03 M15 M16](../STANDARD.md) · [V8](../../docs/prototypes/talos-mobile/account.js) · [ProfileView](Sources/Features/Account/ProfileView.swift) · [UsageView](Sources/Features/Account/UsageView.swift) · [SettingsView](Sources/Features/Account/SettingsView.swift) · [AppearanceSettingsView](Sources/Features/Account/AppearanceSettingsView.swift)

| ID | Evidence | Acceptance target |
| --- | --- | --- |
| S01 | Live path | Open the same profile from Home and Agents, then return to the originating list. |
| S02 | Live path | Show online count and separate service and host availability on the profile. |
| S03 | Live path | Show a seven-day usage summary from profile/read with missing buckets marked. |
| S04 | Live path | Inspect daily or weekly buckets, model totals and cache reads without changing chat ownership. |
| S05 | Live path | Switch system, light and dark modes without losing the current route or draft. |
| S06 | Live path | Switch between system, Simplified Chinese and English and verify persistence and layout. |
| S07 | Dependency | Gate input and completion alerts on a supported delivery contract, opt-in and revocation. |
| S08 | Live path | Select a settings Computer independently and refresh permissions and configuration. |
| S09 | Live path | Read and update sessionMessageSendPolicy with authorization and a confirmed server value. |
| S10 | Live path | Read the workspace identity document with separate empty, denied and error states. |
| S11 | Live path | Link service health to Computer selection, setup and scoped recovery. |
| S12 | Live path | Make the account row lead to the shared profile without a navigation cycle. |
| S13 | Live path | Revoke the grant and clear local credentials and drafts even when revocation fails. |

## Sign-in and Computers

[M01 M02 M16](../STANDARD.md) · [V8](../../docs/prototypes/talos-mobile/startup.js) · [AuthorizationView](Sources/Features/Account/AuthorizationView.swift) · [AccountCoordinator](Sources/Features/Account/AccountCoordinator.swift) · [ComputerDirectory](Sources/Features/Account/ComputerDirectory.swift)

| ID | Evidence | Acceptance target |
| --- | --- | --- |
| D01 | Live path | Verify service, browser grant, identity and Keychain restoration through Connections. |
| D02 | Partial verification | Exercise browser registration, reopen, cancellation, denial, expiry and switching users. |
| D03 | Live path | Recover after service loss, Keychain lock and foreground verification. |
| D04 | Live path | Refresh and select a registered Computer by ID and confirm request ownership. |
| D05 | Live path | Show Desktop setup, refresh and account switch when the directory is empty. |
| D06 | Live path | Block offline selection and show recovery, refresh and alternate Computer actions. |
| D07 | Live path | Provide a dismissible searchable selector with availability groups and current selection. |
| D08 | Live path | Connect the SDK aggregate view, preserve owners and choose one online target for writes. |

## Home

[M03 M04 M05](../STANDARD.md) · [V8](../../docs/prototypes/talos-mobile/mobile.js) · [SessionHomeView](Sources/Features/Sessions/SessionHomeView.swift) · [SessionListStore](Sources/Features/Sessions/SessionListStore.swift) · [ProjectViews](Sources/Features/Projects/ProjectViews.swift)

| ID | Evidence | Acceptance target |
| --- | --- | --- |
| H01 | Live path | Verify accessible icon-only navigation, Home reset and separate compose action. |
| H02 | Live path | Preserve separate list state and scroll anchors across tabs and detail routes. |
| H03 | Live path | Read recent ordinary and Project Sessions with ownership, refresh, pagination and retry. |
| H04 | Live path | Show up to three project shortcuts and the full project directory. |
| H05 | Live path | Resolve waiting actions before showing running state in all filters and project rows. |
| H06 | Live path | Search beyond loaded titles across project, message and device context with complete paging. |
| H07 | Live path | Switch ordinary or project scope before first admission and revalidate staged files. |

## Composer and preferences

[M05 M06 M07 M17 M18](../STANDARD.md) · [V8](../../docs/prototypes/talos-mobile/composer.js) · [SessionComposer](Sources/Features/Sessions/SessionComposer.swift) · [ConversationStore](Sources/Features/Sessions/ConversationStore.swift) · [SessionModelSheet](Sources/Features/Sessions/SessionModelSheet.swift) · [SessionPreferencesView](Sources/Features/Sessions/SessionPreferencesView.swift) · [SessionFilePicker](Sources/Features/Sessions/SessionFilePicker.swift)

| ID | Evidence | Acceptance target |
| --- | --- | --- |
| C01 | Live path | Keep drafts scoped and reject stale receipts after relaunch or ownership changes. |
| C02 | Live path | Choose an available Provider on creation and clear incompatible overrides while keeping content. |
| C03 | Live path | Read back the bound Provider and keep it immutable through every entry point. |
| C04 | Live path | Search models, reset to default and persist supported reasoning options. |
| C05 | Live path | Confirm access escalation, display elevated access and verify reset and downgrade. |
| C06 | Live path | Show why controls are locked while active and restore them when the turn ends. |
| C07 | Live path | Offer supported photo, document, existing-file and automation actions, including multi-selection checks. |
| C08 | Live path | Upload and list scoped files, read back references and stage a compatible file. |
| C09 | Live path | Exercise progress, cancellation, removal, format errors and per-item retry on a real device. |
| C10 | Live path | Verified restored single and mixed messages. XCUI tapped one photo, swiped the stack, opened the visible photo, verified both pages loaded and closed back to the same card. |

## Sessions and execution

[M08 M09 M18](../STANDARD.md) · [V8](../../docs/prototypes/talos-mobile/details.js) · [SessionConversationView](Sources/Features/Sessions/SessionConversationView.swift) · [Transcript](Sources/Features/Execution/Transcript.swift) · [ExecutionView](Sources/Features/Execution/ExecutionView.swift) · [PendingActionView](Sources/Features/Approvals/PendingActionView.swift)

| ID | Evidence | Acceptance target |
| --- | --- | --- |
| R01 | Live path | Send, observe and reopen an ordinary Session with correct role alignment. |
| R02 | Live path | Send and reload a Project Session with its owning Computer and project. |
| R03 | Live path | Load older turns on demand and keep the reading anchor across refresh and streaming. |
| R04 | Live path | Recover the accepted turn after interruption without duplicate admission. |
| R05 | Live path | Show thinking state, public summaries and ordered tool steps with bounded results. |
| R06 | Live path | Inspect commands, edits and durations and interrupt only the active turn. |
| R07 | Live path | Approve one scoped read and reconcile the resulting execution separately. |
| R08 | Live path | Exercise permission, question, denial, cancel and stale approval paths across clients. |
| R09 | Live path | Verified multiple queued messages, editing, ordering, recall, explicit start and steering. Rechecked the queue and unresolved approval. |
| R10 | Live path | Expose connection details, same-scope creation and scope choice for new drafts. |
| R11 | Live path | Open authorized result files from the transcript and handle expiry and denial. |

## Session activity

[M10 M14](../STANDARD.md) · [V8](../../docs/prototypes/talos-mobile/execution.js) · [SubagentTray](Sources/Features/Subagents/SubagentTray.swift) · [SubagentPanel](Sources/Features/Subagents/SubagentPanel.swift) · [AutomationPanel](Sources/Features/Automation/AutomationPanel.swift) · [AutomationStore](Sources/Features/Automation/AutomationStore.swift)

| ID | Evidence | Acceptance target |
| --- | --- | --- |
| T01 | Live path | Keep child dispatch out of the parent timeline and preserve the parent answer. |
| T02 | Live path | Check active counts, completed history, parallel children and return to the same draft. |
| T03 | Live path | Open a child in the shared Session screen at medium or large detent, stream its own updates and verify return by touch. |
| T04 | Live path | Create and pause a real Goal and present its owner and state. |
| T05 | Live path | Resumed a paused Goal and tested clear through the panel action and command resolver. Concurrent changes have unit coverage. |
| T06 | Live path | Created and stopped a scheduled Loop by ID through the panel action and command resolver. Stopping future rounds leaves the current Turn alone. |
| T07 | Live path | Test independent Loop IDs, disappearing targets and coexistence with child controls. |
| T08 | Live path | XCUI opened the Session pill, switched tasks, read the board and returned. Verified three completed members and exclusive pagination. XCUI also edited and reopened a pending plan, confirmed the new revision and observed cancellation during execution. SDK coverage includes pending cancellation. |

## Agent Teams

[M11 M19](../STANDARD.md) · [V8](../../docs/prototypes/talos-mobile/details.js) · [TeamListView](Sources/Features/Agents/TeamListView.swift) · [TeamChatView](Sources/Features/Sessions/TeamChatView.swift) · [QA probe](TalosTests/TeamAcceptance.swift)

| ID | Evidence | Acceptance target |
| --- | --- | --- |
| A01 | Live path | List Teams per Computer, search names and surface pending work. |
| A02 | Live path | Show the leader first with the latest public replies from member conversations. |
| A03 | Live path | Restored a Primary event stream, changed and read back effort with the bound Provider, checked unchanged member defaults, submitted an image and read its preview from history. Verified an image on first contact with an inherited model and a reply. |
| A04 | Live path | Create Teams and members, choose provider defaults, edit, move, hand off and delete. |
| A05 | Live path | Matched reciprocal exchanges for Nova and Echo by request and recipient, then verified the direct response belonged to the selected member. |
| A06 | Live path | Open the [two-member chat](Sources/Features/Sessions/TeamChatExchange.swift) for one authorized request, verify both names and return. |
| A07 | Live path | Show activity and navigate to the corresponding work or member. |
| A08 | Live path | Denied an out-of-workspace read on the delegated Work owner. Confirmed delegation cleanup and stale action invalidation in a second store on the same simulator. |
| A09 | Live path | Verified Primary library metadata, unrelated file exclusion and cross-member denial. Created, read, stopped and rechecked a member Loop. |

The earlier opt-in `--acceptance teams` run used a clean Server image at `6742342ed`,
an ephemeral registered Computer and a dedicated simulator. The SDK probe
verifies the Team and Agent owner, member mutations, leader handoff and
restoration, bound Work and reciprocal exchange messages. The UI probe opens
the corresponding views on the installed app. The iPhone 17 Pro simulator run
on 2026-12-28 captured eleven screens, including the two-recipient selector,
the reciprocal exchange and a verified reply after returning from routines.
The membership writes were exercised through the iOS SDK. The form was
opened in XCUI without saving. A Work detail uses the bound
Work list and its redacted active-turn endpoint. Private Work history and
internal decisions are not part of the public contract. Pending Work approvals
and uncertain delivery retries are covered with test doubles. Multi-recipient
selection does not establish successful delivery to each peer.

## Workspace and projects

[M03 M04 M12 M15](../STANDARD.md) · [V8](../../docs/prototypes/talos-mobile/mobile.js) · [SessionHomeView](Sources/Features/Sessions/SessionHomeView.swift) · [ProjectEditor](Sources/Features/Projects/ProjectEditor.swift) · [ProjectViews](Sources/Features/Projects/ProjectViews.swift)

| ID | Evidence | Acceptance target |
| --- | --- | --- |
| W01 | Live path | Present the six-tool grid as a temporary sheet over either originating tab. |
| W02 | Live path | Route grid shortcuts to the shared device selector and account settings. |
| W03 | Live path | Open a project directory and its scoped sessions on the owning Computer. |
| W04 | Live path | Validate the Computer directory, create a project and rename it by ID. |
| W05 | Live path | Offer folder suggestions, date groups and the full project detail action menu. |
| W06 | Live path | Keep inaccessible projects read-only, then recover after access returns. |
| W07 | Live path | Verify that the default Team and directory agree on the selected Computer. |

## Files, plugins and memory

[M12 M13](../STANDARD.md) · [V8](../../docs/prototypes/talos-mobile/collections.js) · [PluginListView](Sources/Features/Workspace/PluginListView.swift) · [MemoryListView](Sources/Features/Workspace/MemoryListView.swift) · [SessionFilePicker](Sources/Features/Sessions/SessionFilePicker.swift)

| ID | Evidence | Acceptance target |
| --- | --- | --- |
| F01 | Live path | Add a standalone scoped Files browser with search, dates, type and size. |
| F02 | Live path | Prepare, display and close previews and insert authorized file references in new or existing drafts. |
| F03 | Live path | Verify a regular installed plugin toggle, permission denial and reconciliation. |
| F04 | Live path | Inspect local Skills without editing them. |
| F05 | Live path | Verify MCP metadata separately from connectivity and reconcile the V8 read-only policy. |
| F06 | Live path | Search, filter and read scoped memory entries with date and importance. |
| F07 | Live path | Open the related day in the same workspace and preserve the previous filter. |

## Workspace automation

[M14](../STANDARD.md) · [V8](../../docs/prototypes/talos-mobile/collections.js) · [AutomationViews](Sources/Features/Automation/AutomationViews.swift) · [AutomationStore](Sources/Features/Automation/AutomationStore.swift) · [SessionHomeView](Sources/Features/Sessions/SessionHomeView.swift)

| ID | Evidence | Acceptance target |
| --- | --- | --- |
| J01 | Live path | List unfinished and ended tasks with pagination and state-dependent actions. |
| J02 | Live path | Open the owning Session even outside the current page and reconcile state on return. |
| J03 | Live path | Complete the task detail drill-down and synchronize list and conversation controls. |
| J04 | Live path | Start a scoped Goal or Loop draft from Automation without executing it on open. |
| J05 | Live path | Expose built-in maintenance status, last result, pause, resume and run once. |

## Cross-cutting acceptance

[M01 M03 M05 M08 M09 M16](../STANDARD.md) · [V8](../../docs/prototypes/talos-mobile/README.md) · [AccountRoot](Sources/Features/Account/AccountRoot.swift) · [SessionConversationView](Sources/Features/Sessions/SessionConversationView.swift) · [ApprovalStore](Sources/Features/Approvals/ApprovalStore.swift)

| ID | Evidence | Acceptance target |
| --- | --- | --- |
| Q01 | Partial verification | Review language, Dynamic Type, VoiceOver, reduced motion, keyboard and compact layouts. |
| Q02 | Live path | Verify two users and two Computers with colliding IDs, late replies and account switching. |
| Q03 | Live path | Test every path from the root on physical hardware and cross-check with Web. |
| Q04 | Dependency | Confirm production mobile client identity, expiry and revocation with Cloud owners. |
