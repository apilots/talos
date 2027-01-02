# Talos for Android

Native Kotlin and Jetpack Compose client for Android 8.0+ (API 26).
The app ID is `love.talos.android`. Version 0.0.1 targets API 35.

## Build and run

Install JDK 17 and the Android SDK (platform 35, build tools 35.0.0 and
platform tools). Point `ANDROID_HOME` or the ignored `local.properties`
at the SDK. The Gradle 8.11.1 wrapper also runs on JDK 21 with a local
JDK 17 toolchain. From this directory, run

```sh
./gradlew :app:assembleDebug
./gradlew test lint
# Start an emulator or connect a development device before these steps.
adb devices
./gradlew connectedCheck
./gradlew :app:installDebug
```

The debug APK is under `app/build/outputs/apk/debug/`. Use an emulator
with a browser for interactive Talos Cloud sign-in. Never package credentials
or device approval codes. Use an isolated test Computer for live turns.
Keep screenshots and local test scripts under the repository's `output/`.

## Scope and ownership

- `:app` wires the lifecycle and account, workspace and conversation state.
  A verified account selects an online Computer via Connections. Returning
  from the background checks access and reloads server state. A cold start
  verifies the saved credential and returns to Computer selection.
- `:feature:account` owns login, device authorization, directory and offline
  guidance. `:feature:home` lists recent chats and projects. It uses the
  selected Computer's directory browser for project creation and supports
  project renaming, scoped chat lists and continuation from recent chats.
  Type to filter by context. Submit the search to scan user and assistant
  text across paginated history without retaining transcript bodies.
- `:feature:sessions` renders CommonMark and tables, grouped tool activity,
  reasoning, server-issued approval and question cards, and file previews.
  Add images via the photo picker or camera, select documents via the
  system picker, or reuse a Computer file. The session menu shows saved
  artifacts and uploaded files separately or together.
- `:core:designsystem` shares colors, provider artwork and avatars. English
  and Simplified Chinese resources follow Android locale and light/dark mode.
- `:core:storage` protects the credential, scoped drafts and pending sends
  with Android Keystore. Logout clears local data. Do not put prompts,
  credentials or approvals in saved UI state.
- The standalone [Kotlin SDK](../../sdk/kotlin/README.md) owns HTTP, Relay,
  Gateway, SSE and wire projections. The app creates a single
  `TalosClient.production()` per account model and scopes each Gateway to
  the verified user and selected Computer. It persists a request identity
  before sending and never automatically resubmits an uncertain admission.

## Session controls

- On one Computer, collapse Pinned, Projects and Recent chats independently.
  Pending input takes priority over the running indicator. A folder marks an
  idle project chat. Search retains detailed rows.
- Long-press a session to preview up to three recent messages and access
  rename, pin or unpin, and copy ID. The selected Computer provides the
  snapshot and authorizes changes. Deletion stays in the conversation menu.
  Older pages can be loaded above the current history and live turn.
- Choose a Provider when creating a chat. Existing chats keep their Provider.
  Model, effort and permission choices are scoped to the selected computer.
  An unsent draft does not restore an elevated permission override. A Side
  draft restores staged model and permission choices, but requires fresh
  confirmation before sending an elevated permission.
  Git projects offer worktree placement before the first send.
- Use the plus menu for media, files, plugins, Goal or Loop. A draft holds
  one mode at most. Use a dollar sign for a skill and a slash for commands.
  Upload and model input support are independent. Camera capture needs a camera app.
- In a Standard Kernel chat with a running or completed turn, select
  `/side` to open an empty Side or submit `/side <question>` to ask right
  away. The command leaves files on the main draft. Reopen discussions
  from the Side chat pill. The sheet has its own history, queue, file
  picker and stop control. Add a final reply to an idle main draft to
  review and edit it before sending.
- The activity row opens Goal and Loop controls, the read-only delegated
  subagent transcript, Swarm plans and boards, or the server queue. Pending
  approvals block steering. A queue write with an uncertain receipt needs
  review and is never replayed automatically. Queue order changes preserve
  scheduled entries. Clearing a goal or stopping a schedule does not stop
  the current turn.

## Other destinations

- Teams lists the selected computer's teams, members and primary conversations.
  Open a member to view work, files, routines and exchanges. After a public
  handoff, you can send another message while delegated work continues.
  Stop in the composer applies to the current foreground turn. In the
  collaboration sheet, stop an entire request or cancel one delegation.
  Tap a live avatar in the member list, chat header or exchange for a reaction.
  Tap again within 650 ms for a different idle response. Tap the rest
  of the member row to open the chat. Paused, offline and celebrating
  avatars ignore taps, as do photos and static transcript portraits.
  Choose an avatar in the member editor to preview shapes, materials, characters,
  expressions and actions, or upload a personal image up to 2 MB.
  Live avatars use the shared [avatar assets](../shared/agent-avatar/assets)
  and a single draw clock. The Gradle task `prepareAgentAvatar` packs the
  motion samples into a binary asset during the build. Edit only the shared
  sources and regenerate them as documented there. The clock stops when no animated avatar is
  visible or system animations are disabled. Transcript portraits are static.
- The workspace sheet opens projects, files, plugins, memory, automation,
  devices and settings. Use the automation menu to preselect Goal or Loop
  in an unsent draft. Plugin controls and previews require authorization.
- Project detail separates pinned chats from Today, Yesterday and Earlier.
  Its menu can rename the project, switch projects, search across chats on
  the same Computer or inspect the connection. Pull down to refresh.
- Search files by name or MIME type. A preview can add the file to a new
  or existing draft after rechecking the file, project and destination.
  This does not send a message or replace an unresolved send.
- The account menu provides devices, connection details, per-computer
  usage, workspace instructions and the running-turn follow-up policy.
  Language and theme are local preferences.

## Live validation

Build the Server image from the intended main revision in a separate
checkout. Register an isolated Computer, use a temporary data directory,
and point both chat and inner model settings at the repository MockLLM.
Use Connections for authentication, session traffic and event streams.
Exercise the UI and check server state again after each change. MockLLM
checks protocol behavior, not the performance or quality of a live model.
Remove the temporary registration and containers after validation.

See the [Android acceptance matrix](ACCEPTANCE.md), [mobile standard](../STANDARD.md), [client contract](../contracts/README.md)
and [delivery gates](../../spec/feat-075-talos-mobile/design.md).
