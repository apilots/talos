# Talos for iOS

The universal iPhone and iPad app starts at [Talos.xcodeproj](Talos.xcodeproj). Open
the shared **Talos** scheme in Xcode with the iOS platform installed. The
deployment target is iOS 17. The development identifier `love.talos.ios` is provisional.
The initial version is 0.0.1 (build 1). No signing team or distribution credentials
are included. Both app configurations target device families 1 and 2.
Select the destination in Xcode. No device-family override is required.

Read the [shared standard](../STANDARD.md), [SDK contract](../contracts/README.md)
and [delivery gates](../../spec/feat-075-talos-mobile/design.md) first.

See the [V8 feature checklist](V8_COVERAGE.md) for per-flow gaps and acceptance targets.

## TestFlight internal builds

Run `python3 scripts/testflight.py local` from this directory to archive an
unsigned iPhone and iPad Release build and verify its resources without
provisioning or uploading. See [TestFlight delivery](TESTFLIGHT.md) for
account setup, signing and the separate upload command.

## Local device testing

1. Connect an unlocked iPhone or iPad to the Mac and confirm pairing. On the device,
   enable Developer Mode under Settings → Privacy & Security when prompted.
   Restart and confirm on the device.
2. In Xcode → Settings → Apple Accounts, sign in with the account for development.
   Choose the Talos app target → Signing & Capabilities → Automatically manage
   signing and select the authorized team. Keep personal settings local. A
   Personal Team can be used for short-lived on-device tests.
3. Select the connected device and the Talos scheme, then use Product → Run.
   If the identifier is unavailable, use a unique local development identifier
   for that team. Changing the identifier changes the app and Keychain scope.
4. Sign in to Talos Cloud on the device. Use the isolated Computer for live tests.
   Record D03, C09, Q01 and Q03 in the [acceptance list](V8_COVERAGE.md).
   Keep D02, Q04 and S07 open until Cloud support is confirmed.

A generic iOS build with signing disabled only checks compilation and resources.
Installation requires a new signed build for the selected device.

## Implemented flows

1. With an empty Keychain, choose **使用 Talos Cloud 登录**. The app checks
   Connections health, Cloud origin and Relay support. Confirm the matching
   code in the external browser and return to the app. Reopen, cancel, denial,
   expiry, offline retry and Keychain lock have distinct recovery paths.
2. The app verifies the actor through `/v1/user` before saving a new grant.
   Choose an online Computer. With no Computer, sign in to Talos Desktop on
   the intended host using the same account and refresh. Tap an offline
   machine for recovery instructions. Switching machines leaves remote work running.
3. Home groups ordinary and Project Sessions by Computer. On a single
   Computer, collapse Pinned, Projects and Recent chats independently.
   Session rows prioritize pending input, then running activity, then a
   folder for a Project Session. Search preserves the detailed rows. All Computers keeps independent cursors and requires an explicit target before starting work. Open one
   of the three Projects with the most Sessions or search all Projects by
   name or directory. An unavailable Project is read-only. Active rows are checked for pending input before grouping. Search matches titles, projects and Computers immediately. Submit the query to scan message history.
   Tap a row to open the conversation. Long-press to preview up to three
   recent messages and rename, pin, unpin or copy the session ID. Only the
   conversation More menu offers deletion, which requires confirmation.
   Swipe right from the leading edge of the conversation to return to the list.
   Pinned sessions come from the selected Computer and are deduplicated against recent pages.
4. Compose from Home for an ordinary Session or from Project detail for a
   Project Session. The welcome screen inherits that scope. Use More to
   deliberately switch draft scopes. The plus sheet selects one draft mode,
   Goal or Loop. Choosing the other replaces the selection. Tap its icon
   beside the model to clear the mode and keep the draft. The activity row
   above the composer is reserved for live Session state.
   New Sessions default to Talos. Only available Agent Providers
   can be chosen. Pick a model and supported reasoning effort or inherit
   defaults. Existing Sessions keep their Provider. Use the model control to
   inspect and change supported model, effort and permission settings. An inherited permission mode
   sends no override and requires no extra prompt. Explicit escalation still requires confirmation.
5. Send text or staged attachments, receive streamed text, stop a specific Turn or return later.
   The plus menu offers photos, documents and existing Computer files when
   supported by the selected model. Uploads can be canceled or retried.
   Photos preserves JPEG, PNG and WebP data. ImageIO converts other decodable
   still photos such as HEIC, HEIF and AVIF to oriented JPEGs up to 4096 px on the long side.
   Switching a model rechecks attachment support before submission.
   The transcript opens at the newest Turns and supports loading older pages.
   Active Turns use the Computer follow-up policy for queueing or steering.
   On a Gateway with pending steering support, each pending input has its
   own withdrawal menu in the transcript. Reopening restores this list from
   the active snapshot. A Turn that ends before dispatch retains an
   undelivered annotation in history. Subagent reports remain ordinary
   transcript rows without withdrawal controls.
   The queue pill above the composer counts user messages from the Gateway.
   Open the pill and tap a row to edit, move or recall one pending message.
   Desktop and iOS both leave Loop occurrences in their original positions.
   When the Computer accepts dynamic input, a queued text or file can steer
   the active Turn. A pending approval blocks steering. Stopping execution
   interrupts the current Turn and preserves the queue for explicit start.
   Idle Sessions can start a selected item. There is no independent pause
   operation. Ordinary, Project and eligible Primary conversations share
   these controls. A read-only child has no composer or queue controls.
   Network recovery reconciles history and the active snapshot before
   resubscribing. Retry of an uncertain submission keeps the request ID.
6. Expand a Turn to inspect its ordered steps, command, duration, file
   changes and bounded output where available. Consecutive uninspected
   successes collapse under a localized list of distinct activities in
   first-seen order. Failures, active calls and requests stay separate.
   Open a step to inspect numbered file reads, highlighted changes, search
   matches, web references, tool guidance or a command with its output and
   exit code. Public reasoning and execution summaries expand separately.
   A thinking marker without public text remains a status label. History
   and live events preserve the order of text, activity and notices.
   The process starts expanded during execution and folds on completion.
   Its label follows the Web timing and outcome rules. Final answers show
   copy, disabled feedback placeholders, completion time and available
   metrics. For eligible standard sessions, use the reply menu to fork
   through that completed turn. A retry reuses the same request ID.
   MarkdownUI renders replies and Markdown file previews. Fenced code and
   commands support copying. Remote Markdown images never load automatically.
   Open More in an existing conversation to inspect Subagents, Swarm
   and Artifacts. Active tasks also appear above the composer.
   Artifacts opens on All, combining publications and direct uploads with
   separate filters for each source. Files are scoped to
   the current Session and Computer. The Gateway selects membership with
   `artifact/list` and `file/list` with `attachmentsOnly=true`. File paths
   seen in tool output do not grant access. Each tab sorts newest first.
   Adjacent images less than five minutes from the first image on the same
   day and from the same source share the chat photo stack. A document starts a new group.
   After the first Turn of a Standard Kernel Session, choose `/side` or send
   `/side` followed by a question. This also works during a running Turn.
   The first question starts a private discussion. Tap the Side chat pill to
   reopen one, follow up, review a request or stop its own Turn. A blue dot
   marks a new reply observed locally. When the main chat is idle, **Add to
   main draft** appends an answer without sending it.
   A delegated Subagent opens the same Session screen in a resizable sheet. Its own
   SSE cursor, retry state and transcript are independent. The child
   route is read-only. It cannot send messages, approve or stop execution.
   The Swarm pill shows the owning Computer's tasks and board posts.
   Before confirmation, edit responsibilities and success criteria, save
   and review the returned plan. Confirm or cancel the exact task revision
   through `swarm/decide`. Running tasks support cancellation only. A task
   still cancelling can be retried. Only Gateway responses establish state.
7. Review the current request above the composer. Tap a command heading
   to inspect its directory. Pending input hides Stop. A decision applies to
   the displayed request only. The next request appears when a new snapshot
   supplies it. Denial takes precedence over a redundant sandbox cancellation.
   Select a sandbox decision, answer a question or choose an external
   permission option, then confirm. The SDK reads the active Turn again before the
   write. An accepted input is distinct from a finished Turn. Recovery
   refreshes the snapshot without replaying a decision.
8. The account sheet exposes the service, account, Computer switch and
   confirmed logout. Local credentials and drafts are cleared on logout.
   If remote revocation fails the app reports local logout only.
9. Open All Projects from Home or the workspace grid. Add an existing,
   readable directory on the selected Computer. Swipe or long-press an
   available Project to rename it. Directory validation precedes creation.
10. Select Goal or Loop from the composer plus button. Send the prompt to
    activate the System Skill. Tap the task above the composer for details,
    pause, resume or clear a Goal, or stop future occurrences of a specific
    Loop. Clearing a Goal and stopping a Loop require confirmation in the
    panel. In ordinary Session text input the Gateway resolves `/goal clear`
    and `/loop stop <id>`. Recheck the target and reload after the decision.
    Neither action interrupts an executing Turn.
    Workspace automation lists unfinished and ended tasks with a link to
    the source Session. A separate tab shows built-in jobs and permitted controls.
11. Workspace lists installed plugins, MCP servers and local skills. View details,
    confirm plugin state changes, search memory by date, kind or text and open entries.
    Day documents and authorized file previews open on the owning Computer.
12. The Agents tab loads Teams from each connected Computer. Create a Team, add
    members, select a Provider and model, change the leader or move members.
    Open a member for their primary conversation, receipt-linked exchanges,
    work, routines and the member library. The library lists authorized files
    referenced in this member's own conversation. An existing conversation
    retains its Provider, with model and effort choices scoped to the Session.
    Swipe a stack of user photos to cycle through the attachments. Tap to
    open the selected image, swipe between pages and close to return to chat.
    Session subagents remain separate. A child report is read-only and
    cannot be withdrawn as user input. For a failed team turn, show a
    localized explanation derived from the public failure. Editing the
    original question requires an empty draft and never sends it automatically.
13. Settings offers Simplified Chinese, English, system language, light, dark
    and system appearance. View usage, read workspace instructions and change the follow-up policy independently of the current chat. Connection details check service availability.

Project removal and advanced schedule editing stay on desktop. Push
delivery awaits its service contract. Unsupported
action types and confirmed failed-Turn retries require the computer.
Execution previews exclude internal reasoning and raw failures. A best-effort
filter suppresses common credential patterns and limits previews to 4096
characters. Treat the remaining content as private.

## Module boundaries

[Architecture and contribution rules](ARCHITECTURE.md) describe the eleven
app package targets and three independent SDK targets, the app composition root and component ownership.
[Package.swift](Package.swift) declares the graph. The architecture checker
runs before the package tests. The iPhone app links the [Swift SDK](../../sdk/swift/README.md) products TalosModels and TalosSDK, plus the
Features library products. Features groups several modules for the app.

The production origin is fixed to `https://connections.talos.love`. Cloud
currently has no mobile client kind. The browser flow explicitly identifies
`Talos iOS` using the existing `web` kind and accepts only HTTPS on
`cloud.talos.love`. Confirm this compatibility choice with the service
owner and validate with an authorized account before distribution.
No app password field, embedded login, redirect token or provider key is used.

Credentials use `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`. The
ephemeral HTTP session rejects redirects. Each scoped client captures one
verified user and Computer. Changing scope invalidates view callbacks.
Foreground revalidation gates session reads. Backgrounding stops observation
without interrupting the remote Turn. Drafts are versioned, isolated by
user, Computer and destination under Application Support, file protected
on iOS and excluded from backups. A pending send is written atomically
before dispatch. Matching acknowledgements alone clear pending records.

## Verification

Run `python3 mobile/ios/scripts/check_localization.py` after copy edits.
Simulator-only `ReviewTests` render synthetic states. For authorized
live acceptance use `mobile/ios/scripts/ios_public.py` with
a dedicated Simulator and a local server image. Use `--computer`
to identify the host and its isolation environment. The normal run grants one
read of the seeded test file and creates disposable memory, project, attachment
and MCP configuration data. The host stops the temporary Computer and removes
its registration to test offline handling and directory refresh.
The additional `--activities` run checks a Goal, a Loop, child Sessions,
streaming and queued input. Add `--second-computer "Docker 2"` to exercise
Computer selection and independent configuration readback. Run the separate
`--controls` scenario to pause and resume the isolated retention job, resume a
Goal, restore two pending steering messages, withdraw one while a second
observer watches, and stop the active Turn. The probe does
not run cleanup on demand. All scenarios use real model calls. Each creates
a fresh isolated Computer,
selects it by ID and removes it after the test. The host performs device-code
approval. The browser form is outside the scope of this test. Review images
may include the QA account name and directory. Keep them local.


For the focused acceptance matrix, run one `--acceptance` scenario at a time.
The `workspace` scenario adds a documentation-only plugin, creates a disabled
directory entry and temporarily moves one test project inside the disposable
Computer. The `execution` scenario exercises approval races, pagination and
Loop reconciliation. The `composer` scenario checks staging, file-only and
mixed inputs and result-file permissions.

The `teams` scenario checks membership changes, leader transfer, work and
authorized agent-to-agent exchanges. The isolated Computer runs the specified
local Server image. Real model responses determine the content of the exchange.
Review the resulting XCUI screenshots in the private diagnostics directory.

The `members` scenario verifies model selection, image input, multi-member
delivery, a direct reply, scoped files, Loop state and approval of delegated
work. The `member-work` scenario starts with an image in a new member's
first message, then checks the member library, Loop lifecycle and delegated
approval with a second observer. The `media` scenario uploads test images and checks the restored
transcript, stack gestures and modal pager. The `swarm` scenario submits a
bounded writing task, confirms the exact plan revision via the SDK, checks
the board cursor and opens the activity from the Session.

Additional isolated scenarios for `--acceptance` include the following.

- `swarm-control` cancels a pending plan, then uses XCUI to edit, reopen,
  confirm and cancel a second plan during execution.
- `automation-control` exercises Goal and Loop cancellation and queued
  message recall while a different approval is still pending.
- `commands` routes both management commands through the conversation
  store and verifies that they create no extra Turn.
- `automation-touch` opens the queue, Goal and Loop confirmation controls
  through XCUI in three separate Sessions.

Use a new, empty iOS Simulator for `navigation`, `interaction`, `media`, `swarm`, `swarm-control`, `automation-touch` or `teams`. Give the temporary
Computer a unique display name ending in `Docker Touch`. The host prepares a
Cloud grant in the app keychain, runs the installed app with XCUI, then
revokes the test grant and clears the matching entry. These cases change
device preferences and create local drafts. Remove the dedicated Simulator
after the run. The signed-out tests require an empty Simulator and
the separate `TALOS_SIGNED_OUT_QA=1` test environment setting. They audit
the large-type login screen and reopen Safari before cancelling registration.
To verify expiration, run only `LiveConnectionsTests/testLoginExpiry` with
`TALOS_IOS_ACCEPTANCE=expire` in the test environment. It leaves the code
unapproved for the full server lifetime, resumes, retries and cancels. Never include Cloud grants in captures.
Inspect each PASS or PARTIAL line even on a successful XCTest exit.

From the repository root on a Mac with Swift Testing available, run

```sh
python3.12 sdk/contracts/validate.py
sdk/swift/scripts/test.sh
mobile/ios/scripts/test.sh
```

The scripts run SDK, state and cross-layer tests with synthetic responses,
including a browser grant, scoped directory and Session, text admission,
live delta, Project routing, execution steps, child observation, stale
approvals, automation activation and recovery, Project mutations and logout.
They also support installations where the standalone
Command Line Tools keep Swift Testing outside the default search paths.

With Xcode first launch complete and an installed simulator runtime, run

```sh
export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
xcodebuild -version
xcrun simctl list devices available
xcodebuild build -project mobile/ios/Talos.xcodeproj -scheme Talos \
  -destination 'generic/platform=iOS Simulator' \
  -derivedDataPath "$PWD/output/ios-derived"
xcodebuild test -project mobile/ios/Talos.xcodeproj -scheme Talos \
  -destination "platform=iOS Simulator,id=$SIMULATOR_UDID" \
  -derivedDataPath "$PWD/output/ios-derived"
```

Set `SIMULATOR_UDID` to an available iPhone ID. The app-hosted tests cover
Keychain isolation and the bundled portrait. Use a clean simulator. Keep
the authorized end-to-end pass separate. Cover a small and a large iPhone,
both appearances, Dynamic Type, Chinese input, offline recovery, switching
Computers, logout during a request and a physical device lock cycle.
Capture redacted outcomes only.

The [public Simulator acceptance runner](scripts/ios_public.py)
uses the app-hosted test bundle and a short-lived, isolated Computer. It
requires an authorized test account and stays disabled during normal tests.
