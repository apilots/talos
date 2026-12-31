# Talos Swift SDK

This independent [Swift package](Package.swift) targets iOS 17 and macOS 14.
`TalosModels` exposes domain values, typed errors and service protocols.
`TalosWire` contains generated Codable values and preserves omitted, null and
present fields. `TalosSDK` provides the client and transport implementations.
All three products are independent of the iOS app, SwiftUI and Keychain.

## Remote access

`ConnectionClient` handles Connections health, browser authorization, current
user, Computer discovery and logout. Supply an explicit browser login profile
to identify the calling application. The host app opens the browser, protects
credentials and manages lifecycle. Given a verified credential and an online
Computer from its directory, create one scoped client and reuse it.

```swift
import TalosModels
import TalosSDK

func sessions(_ connections: ConnectionClient, credential: Credential,
              computer: Computer) async throws -> SessionPage {
    let gateway = connections.gateway(for: computer, credential: credential)
    return try await gateway.recent(cursor: nil)
}
```

The remote origin defaults to `https://connections.talos.love`. A scoped
`GatewayClient` uses the same transport, carries `x-talos-computer` on product
requests and streams, and supplies `nodeId` where required. The caller must
replace the client on account or Computer changes. Do not forward a prepared
automation activation to a different Computer. An unauthenticated read may
bootstrap the same actor once. An uncertain write requires reconciliation.

## Agent Teams

Use the scoped `GatewayClient` as `AgentTeamServing`. Read `agentTeams()` and
`agentMembers(teamID:)` before selecting a member. Create an `AgentDraft` with
a stable ID. Provider selection is fixed after creation. Read fresh revisions
before editing membership or handing off the leader role.

Verify the reserved primary session with `verifyAgentSession` and send text
via `sendAgent`. Preserve the request ID across uncertain retries. A public
`SessionSnapshot.agentReceipts` entry can authorize a request-specific lookup
through `agentExchange`. Filter the returned exchange to the selected peer.
For private Work, use `agentWork` and `agentWorkSnapshot`. The latter exposes
the running state and pending decision without any private messages.

Use `HTTPClient.health()` for Gateway health and `capabilities()` for discovery.
`GatewayClient.previewResource(previewID:resourcePath:offset:limit:)` returns a
validated HTTP byte range. Use the same preview lease and close it after use.

## Gateway API

The [method matrix](METHODS.md) maps all RPC methods to Swift, including
their inputs and results. Both transports use the same `GatewayAPI`.
Import `TalosWire` alongside `TalosSDK` when naming `Wire` types explicitly.
Keep account discovery on `ConnectionClient.api(credential:)` and login on
`loginAPI`. On a verified Computer use `gateway.api`. For a direct HTTPS
Gateway origin use `HTTPClient(origin:).directGatewayAPI(credential:)`.

```swift
import TalosSDK
import TalosWire

func pin(_ sessionID: String, on gateway: GatewayClient) async throws -> Wire.SessionInfo {
    let response = try await gateway.api.sessionPatch(.init(
        pinned: .value(true), sessionId: sessionID
    ))
    return response.session
}
```

- The generated HTTP table covers REST routes and RPC dispatch through
  `POST /v1/app/request`. This includes `config/delete`, which the current
  Gateway routes to a service that rejects deletion. Dedicated HTTP adapters
  handle browser login, workspace version preconditions, Turn admission,
  recovery, file preview and artifact transfer. The two event operations use
  `subscribeTimeline` and the returned handle's `unsubscribe()` on SSE.
  Calling an App Server-only method over HTTP throws
  `GatewayTransportError.unsupported`.
- For App Server, construct `JSONRPCTransport(input:token:computerID:responseTimeout:write:)`
  with an asynchronous byte stream and an atomic writer. The host owns the
  process or channel. Call `initialize(clientName:version:)` and pass the
  transport to `GatewayAPI(transport:)`. Call `setSessionToken` after login
  or logout and `close()` on shutdown. Default response timeouts are 30
  seconds and 900 seconds for plugin installation and update. This client
  advertises event replay and declines general server requests. It accepts
  desktop frames for registered streams.
- Use `listAllComputersAgents`, `listAllComputersProjects` and
  `listAllComputersSessions` on `ConnectionClient` for cross-Computer views.
  Pages preserve Computer identity and report offline and unreachable hosts.
  A global cursor is separate from a single Computer's cursor.
- `GatewayField.absent` omits a key and `.null` writes JSON null. Use
  `.value(false)` for an explicit false. The wire layer keeps the Gateway's
  exact field names, including mixed camelCase and snake_case variants.
  Complete business error envelopes expose typed `GatewayAPIError.detail`.
  The high-level service interfaces use `ServiceError`.
- Keep the same client request ID across retries of an uncertain Turn.
  `gateway.api.startTurnWithReconciliation(_:)` dispatches once. On a lost
  response it reads the active turn once.
  An `.uncertain` result may include a candidate turn ID.
  This does not establish that the request was accepted.
  `prepareAutomation(text:mode:)` resolves slash input and checks the
  Computer's enabled System Skills. Persist the resolved activation with the
  original Turn. Scheduling and execution remain Gateway responsibilities.
- Use `subscribeTimeline` on the Computer client or JSON-RPC transport and
  consume the ordered event stream. SSE handles have local IDs. RPC handles
  retain the server subscription ID. Refresh queue and automation snapshots
  after reconnect. For persisted events only, `gateway.followTimeline` starts
  after a supplied event ID or the latest stable history. It follows replay
  pages and deduplicates by session sequence before reconnecting. Return
  false from the callback to stop. Set `maxRecoveries` to bound reconnects.
- Use `uploadFile` and `publishArtifact` with Data, `downloadFile` for
  in-memory downloads and `streamFilePreview` for chunked consumption.
  HTTP multipart uploads buffer the request. `connectDesktop` accepts a
  Gateway grant and exposes a binary stream via WSS or App Server.

## Development

From the repository root, run `python3 sdk/swift/scripts/generate_routes.py`
after updating the [shared contracts](../contracts/).
Run `sdk/swift/scripts/test.sh` to check generated artifacts and run Swift
Testing on macOS with synthetic transports. The generated call test invokes
each Swift method against a local echo transport using schema-shaped data.
The shared examples check business cases separately. Run `mobile/ios/scripts/test.sh`
for application tests. These checks do not authenticate to a live service.
Verify the application flow through Connections on a test Computer before
release. UI coverage is tracked in the iOS application suite.
