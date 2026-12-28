# Mobile client contract

This guide specifies the native SDK behavior against `335b35578`. Keep all
routes behind the SDK. Follow the [Gateway manifest](../../talos-rs/crates/gateway/app-protocol/src/manifest.rs),
[generated routes](../../talos-app/ts-sdk/packages/core/src/generated/gateway-client.ts),
[SDK special transports](../../talos-app/ts-sdk/packages/core/src/client.ts)
and [browser adapter](../../talos-app/ts-sdk/packages/browser/src/index.ts).
Use exact field names and preserve omitted, null, false and empty values.

The [cross-language workflow](../../sdk/README.md) owns wire examples and
[generated routes](../../sdk/contracts/gateway-http.json). The [Swift SDK](../../sdk/swift/README.md) is a separate package.

## Identity and routing

```text
AccountKey  = (HTTPS origin, verified userId)
ComputerKey = (AccountKey, nodeId)
SessionKey  = (ComputerKey, sessionId)
DraftKey    = (ComputerKey, destination)     // ordinary, project(id), session(id), agent(id)
ActionKey   = (SessionKey, turnId, actionId)
StreamKey   = (SessionKey, historyGeneration)
```

1. Use `https://connections.talos.love` as the production origin. Read
   `/health` for connectivity and `/v1/capabilities` for Relay support.
   Neither proves identity, Computer availability or Team support.
2. Follow [Cloud login](../../talos-app/web/src/features/auth/api.ts).
   POST `/v1/auth/login/start` with a supported client kind. The iPhone
   development build uses `client_kind: web` and `client_name: Talos iOS`
   for browser authorization pending a mobile kind decision. Open the
   vetted HTTPS `login_url` in the system browser. Poll
   `GET /v1/auth/login/status?login_id=…` at the returned `interval_ms`.
   Keep only the live attempt. On foreground check expiry and resume polling.
   Pending, denied, expired, network failure and cancellation have different
   retry paths. Never take a token from a browser return URL.
3. Verify the authenticated actor with `GET /v1/user`. Send a bearer token
   only to the pinned service origin. Refuse authenticated redirects.
   A 401 may require one same-actor bootstrap via `/v1/user`. Never recurse,
   refresh across identities or replay an ambiguous non-idempotent write.
   A 403 is a permission failure. Show a localized error with a recovery
   action, never the raw server body.
4. Root reads include `computer/list`. Use an immutable Computer client
   carrying `x-talos-computer: <nodeId>` on product calls, uploads and
   streams. Populate `nodeId` where required by the method. Reject any
   disagreement between body, handle and route. A phone never calls the
   host registration or outbound Relay endpoint.
5. Combined lists follow the [SDK ordering](../../talos-app/ts-sdk/packages/core/src/all-computers.ts)
   by timestamp descending, Computer ID then resource ID ascending. Preserve
   per-host cursors and unavailable hosts. A failed page is never an empty
   authoritative result. All mutations resolve one owner first.
6. Logout invalidates the account epoch immediately. Attempt `auth/logout`
   with the captured credential, cancel streams, discard callbacks and clear
   tokens, pending authorization, drafts, private files and caches regardless
   of transport outcome. A failed remote logout cannot be shown as revocation.

## Provider binding

`providerKind` identifies the execution environment. `modelRef.provider`
identifies a model configuration. Do not derive either from a brand label
or substitute one for the other.

| Context | Catalog and write rule |
| --- | --- |
| New ordinary or Project draft | Read `agentProvider/list` for the selected Computer. Default to `kernel` (Talos). Offer available Codex, Antigravity, Claude Code and Pi as advertised. Read `model/list` for `nodeId` and `providerKind`. Supply the chosen `providerKind` only on creation. |
| Existing Session | Use the returned `SessionInfo.providerKind` as read-only. Omit it on continuation and patch. Scope the catalog to the bound Agent when present. |
| New Agent | Select the current Team on its Computer, otherwise a verified default Team when supported. Use the Computer catalog for Talos and query by Provider for another execution environment. `agent/create` binds `agentRef` and `providerKind`. Send `modelSelection: null` for inherited defaults. |
| Existing Agent | Query models by `agentId` without `providerKind`. Lock Computer and Provider. Save an explicit default through `agent/update` with definition and metadata revisions. On conflict reload before editing. A Session patch does not edit its Agent. |

Provider change invalidates the previous catalog request, model, reasoning,
native options, permission override and outstanding admission identity.
Preserve text, Team and file references. Recheck file kinds and automation
support before sending. Recheck availability on foreground. A missing
Provider remains visible on an existing binding with a recovery explanation.
Never execute via a fallback Provider without user selection.

The model query accepts either `providerKind` or `agentId`. Key responses by
Computer, selection type, selected ID and request revision. Use advertised
`selection_capabilities`, `agentOptions`, `agentInput` and permission modes.
Respect Provider-managed selection, including an empty model ID. Resolve
`xhigh` as a wire value. No catalog means unknown capability. Wait for a
usable catalog for non-kernel submission. An inherited choice stays unset
even when previewing the current default.

Agent creation needs a stable Agent ID, name, enabled flag, description,
avatar and the selected defaults. The Team branch adds `teamId`. Main does
not accept that field. Gate the Team action until that contract is present.
When creating the identity document after a successful create, retain the
confirmed Agent reference on failure. Retry only that document write using
its version precondition. See [AgentEditorDialog](../../talos-app/web/src/features/agents/AgentEditorDialog.tsx)
and [useSessionProviderDraft](../../talos-app/web/src/pages/chat/useSessionProviderDraft.tsx).

## Submission and control

| State | Operation and transition |
| --- | --- |
| Staged attachments | Upload to `POST /v1/files` as multipart `metadata` JSON and `file` bytes. Personal and project scopes are distinct. Keep the server `fileId`. Cancel, remove or retry a failed item. Missing display metadata never silently discards an uploaded reference. |
| New Session | Persist a revision, generated Session ID, exact request body and idempotency key together before dispatch. Set `clientRequestId` and HTTP `idempotency-key` to the same value on `POST /v1/turns/start`. Include Project, model selection, optional access and ordered input parts. |
| Admission uncertain | Suppress double taps. Reconcile with server history and active Turn. An unchanged manual retry reuses the original body, IDs and key. Editing creates a new identity. Warn if the previous result is unknown. Never silently resubmit on reconnect. |
| Admission acknowledged | `pending` is unresolved. `accepted` establishes the Session and Turn, not completion. Clear only the matching draft revision and navigate only if still at its source. Keep the draft for `failed` and `failedNoFirstEvent`. A deliberate failed-Turn retry uses `turn/retry`. |
| Idle Session | Serialize model or permission writes via `session/patch`. Supply the changed `conf` field with its sibling null as Web does. Use `resetPermissionMode: true` to inherit. Wait for returned state before sending. Confirm any transition to `fullAccess`. |
| Running | Apply `sessionMessageSendPolicy`. Steer via `turn/input` only for an identified running Turn with dynamic input, no pending action, no cancellation and no Skill selection. Otherwise add via `messageQueue/add`. A queued item is not proof of execution. |
| Awaiting input | Resolve only the current ActionKey via `turn/input`. Use offered decisions or exact external option IDs. Keep response acceptance distinct from completed execution. If state changed, refresh and invalidate the previous controls. Never retry an uncertain approval automatically. |
| Stopping | `turn/interrupt` targets an exact Turn. Reconcile cancelled, already completed and cleanup unconfirmed separately. `automation/execute` affects the selected automation. A navigation cancellation sends neither operation. |

## Timeline and lifecycle

Use the [Web recovery algorithm](../../talos-app/web/src/features/chat/timeline-recovery.ts)
and [Gateway replay](../../talos-rs/crates/orchestration/service/src/timeline/replay.rs) as references.

1. Load `session/history` with descending pagination and `session/active_turn`.
   Reject mismatched generations. A confirmed generation advance discards
   the old live tail and cursor. Use the newest page's `lastStableEventId`.
   Never let a late older page advance the cursor.
2. For an unfinished Turn restore the matching active snapshot and its
   `lastEventId` together. Avoid duplicating a Turn already present in history.
   Do not replace newer local content with an older snapshot.
3. Subscribe to `GET /v1/sessions/{sessionId}/events` with
   `Accept: text/event-stream` and `after_event_id` from applied state.
   Decode UTF-8 incrementally, accumulate multiline data, dispatch on blank
   lines and ignore keepalives. Preserve opaque IDs. Apply events in sequence
   once. Advance the cursor only after applying the event. Refresh projections
   for `session/activeTurnChanged`, `messageQueue/changed` and `automation/changed`.
4. A stream close, transport failure or `[DONE]` alone never establishes
   success. On a gap or reconnect use `/v1/sessions/{sessionId}/timeline/recovery`
   and consume `replay.nextCursor` pages. Do not leap to a high-water mark.
   On expiry reread history and active state and avoid a rejected cursor.
   Back off with jitter and expose manual recovery after repeated failures.
5. Backgrounding cancels the phone subscription without stopping execution.
   Foregrounding verifies account, Computer and current action before accepting
   input. Preserve draft revisions and pending admission records across process
   death. Never persist a cursor without the state it covers.

## Other SDK surfaces

- `project/list`, `project/create`, `project/patch` and `fs/directory/read`
  operate on host directories. Use `file/list`, `file/read` and scoped previews.
- `session/subagents` supplies child identities. Use authorized child data
  for execution details. Keep Agent deliveries and Session children distinct.
- `automation/commandCatalog` and `automation/resolveCommand` prepare supported
  actions. Refresh `automation/read` and `automation/list` after mutations.
  Use `builtinJob/list` and `builtinJob/control` for maintenance.
- `plugin/list`, `plugin/read` and supported enable/disable operations apply
  to installed plugins. `skills/list` and `mcp/server/list` are read-only here.
  Use `memory/search`, `memory/get` and `memory/file/read` for memory.
- `profile/read`, workspace document reads and scoped config access back
  [settings](../STANDARD.md#settings-boundaries). Match Web's
  [policy update](../../talos-app/web/src/shared/api/session-message-send-policy.ts).
  Do not write unrelated configuration fields.

## Shared checks

Run `python3.12 sdk/contracts/validate.py` from the repository root with
`jsonschema` 4.x. To prepare a local environment without modifying system Python, run

```sh
python3.12 -m venv output/mobile-check
output/mobile-check/bin/python -m pip install 'jsonschema>=4.18,<5'
output/mobile-check/bin/python sdk/contracts/validate.py
```

[Cases](../../sdk/contracts/cases.json) contain unwrapped synthetic
values. The checker reads the upstream schema. Native SDK tests must also check
transport headers, success/error envelopes, streams and behavior under failure.

### Tagged Turn inputs

The Gateway schema, Rust Serde, TypeScript and Swift use the same tagged
field names. Use only the spelling for the selected variant. Both examples
are included in [the shared cases](../../sdk/contracts/cases.json). The
Gateway HTTP test 'submit_turn_input_handler_resumes_a_waiting_user_action'
exercises the approval flow. Verify both through Connections before release.

```json
{"type":"userActionResponse","actionId":"demo-action","response":{"type":"sandboxApproval","response":"deny"}}
```

```json
{"type":"queuedMessage","messageId":"demo-message"}
```
