# Talos Kotlin SDK

The JVM 17 library exposes [TalosClient and GatewayClient](src/main/kotlin/love/talos/sdk/Talos.kt).
The Android build in `mobile/android` includes this directory as `:sdk`.
The library has no Android framework, storage or UI dependency.

`TalosClient.production()` uses only `https://connections.talos.love`. Call
`checkService()` for health and Relay discovery. Pass your app identity to
`startLogin(CloudLoginStartRequest(CloudLoginClientKind.web, "My App"))`.
The no-argument overload identifies itself as Talos Kotlin. Open the returned
`LoginAttempt.loginUrl` in the system browser, poll according to the
current interval until expiry and verify the authenticated credential
before saving it. A restored credential also needs verification.
A Computer client binds one credential and one node for its lifetime.
Cancel its consumers on account or Computer changes. Logging out stops active
session observations and SSE streams for the matching user and token on
this client, including streams on other Computers.

## Ordinary and project sessions

- `recent(cursor)` returns one page of ordinary sessions for this Computer.
  Use `allRecent` for the mixed list and `projectSessions` for one project.
  Use `projects` and `directory` to check the project and its directory.
  Treat a failed page as unavailable. Keep the previous page and cursor.
- `observe(sessionId)` emits a full snapshot of the latest 20 completed
  turns and the active turn, then updates while running. Each emission
  replaces the previous snapshot. Messages include attachments, activity
  and final-answer metrics when available. Only resolve a pending action
  against its original session, turn, input and request contents.
  During recovery, `reconnecting` keeps the previous activity visible.
  `primaryCompletion` identifies a delivered Primary reply or a non-cancelled
  failure on the last settled turn, including historical turns. Its timestamp
  is in seconds. Only animate fresh transitions after loading the baseline.
  On interruption, start a new collection to rebuild from server state.
  Use `observeTimelineCursors(sessionId)` for IDs of newly applied records
  after the stable history boundary, including replayed records. An active
  snapshot never advances this subscription. Cancel collection when done.
  Explicit completion or session deletion ends the stream.
- Generate and persist the session ID, request ID and text and files before
  `send`. New sessions bind the optional project and choose a supported Provider or inherit the kernel model and
  permission defaults. Continuations omit the provider. A transport error
  leaves admission uncertain. Reconcile against history before attempting
  an explicit retry with identical arguments. Never treat admission as
  completion.
  For typed requests, `startTurnWithReconciliation(request)` submits once.
  If the reply is lost in transit, it reads the session's active turn.
  Explicit HTTP and API errors propagate without a follow-up request.
  `TurnStartResult.Uncertain` carries the original error and a possible
  matching turn. Verify the match against history before retrying.
- `sideChats(rootId)` lists only Side discussions under a Standard Kernel
  root. Call `askSide(rootId, null, requestId, text)` for the first question.
  Pass the returned child session ID as `sideId` for subsequent questions.
  Retry an uncertain submission only with the original request ID, input
  and settings. Use the child ID for observation, approvals, queue and stop.
- `stop` targets the exact active turn. A cancelled observation only closes
  the subscription. Check the returned outcome before reporting cleanup.

## Remote Gateway

Use `TalosClient.production().forComputer(credential, nodeId)` to obtain a
`GatewayClient`. Its [remote methods](src/main/kotlin/love/talos/sdk/RemoteGateway.kt)
use the same account and Computer as the generated HTTP bindings.
Use `TalosClient.forOrigin("https://gateway.example.com")` for a custom
Gateway. HTTP is available only on loopback. Call `health()` or
`capabilities()` to inspect discovery responses directly. Account and
computer-directory operations omit the selected Computer header.

`gateway.typed` accepts generated Kotlin requests and returns typed responses.
For example, `gateway.typed.fileContent(FileReadRequest("file-id"))` returns
file metadata and Base64 content. Import wire models from
`love.talos.sdk.generated`. Nullable PATCH fields use `PatchField.Omitted`
to preserve a value and `PatchField.Value(null)` to send JSON null.
The existing JSON methods remain available for raw payloads.

Run `python3 sdk/kotlin/scripts/generate_gateway_bindings.py` from the repo
root after updating the shared inventory or protocol schema. Add `--check`
to verify generated sources without rewriting them.

- Use `filePreviewPrepare`, `filePreviewRead` and `filePreviewClose` for
  preview leases. `filePreviewResource(id, path, 0L..15L)` reads an inclusive
  byte range and validates the partial response. Release the lease after use.
- Use `llmConfigRead()` and `llmConfigWrite(config)` for the dedicated LLM
  endpoint. `workspaceDocWrite` maps an expected version to a conditional
  write and requires a new document when the version is absent.

- Use `turnRetry` for a terminal turn. Pass its original message ID, a stable
  client message ID and the full `AgentUserInput` JSON object. Reuse both IDs
  for the same admission attempt.
- Collect `sessionEvents` for raw SSE records, optionally filtered to a turn.
  Store the last timeline event ID for resumption. Completion and session deletion
  end the stream cleanly unless the server reports an error. Other
  terminations raise a `TalosException`. Stream closure alone
  does not establish turn completion.
- `desktopStream` takes a `DesktopOpenRequest` and an outgoing flow of binary
  media frames. Each collection requests a fresh grant and redeems it on
  the same origin over WSS. The SDK splits outgoing bytes into 64 KiB frames
  and accepts incoming frames up to the same limit.
  Cancel the collector to stop the socket and the outgoing flow.
- `configGet` takes a config path and `configUpdate` takes a tagged
  `ConfigValue` JSON object.

## Session and computer capabilities

Use the same authenticated Gateway for session management, providers,
worktrees, skills, team members, usage, preferences and workspace data.
Use `olderHistory` with the cursor from the current snapshot. Merge only
contiguous pages in the same generation. A child session uses its own
observer. Never send or approve on behalf of a read-only child.

Read automation, queue and Swarm snapshots before changing them. Decisions
must match the displayed task identity and revision. Acknowledged input
does not imply a completed turn. The queue add endpoint has no client
idempotency key. Reconcile an ambiguous response before resubmitting.

For a verified member chat, collect `observePrimary(sessionId)` while the
screen is visible, including idle periods. Use `sendAgentAdmission` to
track the accepted turn separately from the text echoed in history.
Only stop that foreground turn with `stop`. Use `interruptRequest` for
an entire handoff or `cancelDelegation` for a single branch.

After verifying the member and Primary binding, use `delegationSnapshot`
to read both active branches and `completedIds`. Only an explicit completion
of a previously observed branch indicates live success. An empty list may
also follow cancellation. When editing a member, leave all avatar fields
unset to preserve the original avatar. A shape selection carries its color
and material, while an image uses a personal file ID.

## Files

Use `uploadAttachment` or `computerFiles` to stage files, then pass the
same metadata to `send`. A failed preflight is distinguished from an
uncertain admission via `TalosException.attachmentCheckFailed`.
Use `sessionFiles` with separate cursors for uploads and saved artifacts.
Resolve history references with `attachment`. `loadAttachment` validates
the preview, bounds its size and closes its lease even on cancellation.

Run `gradle -p sdk/kotlin test` from the repository root for
JVM tests using local HTTP fixtures and the [shared cases](../contracts/cases.json).
