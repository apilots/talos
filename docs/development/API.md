# Public API conventions

Use typed domain objects with reachable management paths. Keep shared fields on
the owning object and variant fields on typed variants. Mark experimental
surface in the schema and verify it at runtime.

## App Server and JSON-RPC

- Extend the current major protocol. Use singular `<resource>/<method>` names.
  Keep wire names and tags in camelCase. Configuration APIs may mirror documented
  snake_case configuration keys.
- Name types for their owner. Service, Gateway and SDK use `Request`/`Response`.
  JSON-RPC uses `Params`/`Response`/`Notification`. Execution SPI uses
  `Params`/`Result`. Share one definition for each semantic object.
- Use string IDs at the boundary and integer Unix-second timestamps. Rust
  timestamp fields use the `*_at` suffix.
- Preserve the distinction between omitted, null and empty values. Current
  optional payload fields serialize as null when unset. An empty request may
  use `Option<()>`. For request flags that default to false, use a bool with a
  serde default and omit false if appropriate.
- Use cursor pagination for new list methods. Inputs are `cursor` and `limit`.
  Outputs are `data` and `nextCursor` on the wire.

The [schema fixture tests](../../talos-rs/crates/gateway/app-protocol/src/schema_tests.rs)
check generated JSON Schema and TypeScript against Rust. Run the
[owning generators](DEVELOPMENT.md#generated-artifacts) after changing a wire type.

## Computer registration

Cloud Computer registration uses `POST /v1/connections/register` (JSON over
HTTPS with `x-talos-node-id` and bearer credential) followed by an outbound WSS
Relay connection to `talos-connections`. `NodeType` (`personal` for Desktop
hosts, `managed` for `talos-server`) is an internal host ownership authority
rather than a caller-selected registration parameter; `NodeMode` describes
attachment as `embedded` or `remote`. Database migrations handle persisted
state during upgrade.

## Model reasoning effort

Upgrade clients and Workers together before selecting Max. Provider aliases
reuse the advertised reasoning option.

## Subagents

`spawn_agent` accepts an optional `modelSelection` with a `modelRef` (provider
and id) and optional `reasoningEffort`. Omit the selection to inherit the
calling session's effective model and effort. An explicit model without an
effort uses that model's default. Invalid selections fail before child creation.
The Worker advertises configured model identities and supported efforts in
the tool description.

`session/subagents` and `GET /v1/sessions/{sessionId}/subagents` page through
a primary session's descendants, active first. Each entry includes the child
reference, effective model selection, status and status timestamp. The same
actor can read child history, active turn and timeline under the parent's
access checks. Child sessions remain outside ordinary session management
and direct turn submission.

## Session messages

Use `session/send` or `POST /v1/sessions/{sessionId}/send` with `sessionId`,
`clientRequestId` and a tagged `input`. A text input has `type: "text"` and
`text`. A forward has `type: "forward"`, `turn` and `messageId`. Both Sessions
must belong to the caller on the same Worker. Reuse the same request ID and
payload after a lost response. The Worker returns the destination `messageId`
and `turn` on acceptance. Completion is observed through the usual timeline.

Interactive `session/get` and `session/history` requests wait for a sleeping
Talo to wake. Background refreshes send `passive: true` to read only from
an already running Worker without extending its idle deadline.

A completed Turn can include multiple `sessionInputs` in `session/history`.
Each pairs its destination message ID with the original message ID and the
roles of the author and sender. Source Session and account IDs stay private.

## Compatibility review

Review affected callers and replay paths for changes to fields, defaults, errors,
ordering and state transitions. Test the value across each changed boundary.
For errors, see [Error handling](DEVELOPMENT.md#error-handling).

## Execution capture capacity

Upgrade Workers and execution-history consumers together before transferring
captures above the former 256 KiB boundary.

## Personal Agent Session binding

StartTurnRequest.agentId selects an exact definition together with nodeId only
when creating a Session. Existing Sessions reject a different Agent identity.
Session get/list responses expose agentId only when includeAgentIdentity is true.
The flag defaults to false and is omitted from ordinary requests. Agents UI
requests the identity explicitly. Session list filtering occurs in Store.
The internal start-command fingerprint preserves main's existing nine-field order
when agentId is null and appends a non-null agentId. Unset Agent selectors are omitted for compatibility with strict older clients. This does not alter ModelSelection or migrate stored receipts.

### Personal Agent directory activity

`agent/list` reads the requesting user's fixed Session timestamp (`activity.lastActivityAt`, Unix seconds). The directory orders by Session activity before cursor pagination,
using definition creation time for Agents without a conversation. Definition
reads and saves return null activity and do not read execution history. This
is a read projection, not another persisted activity log or Worker polling API.

`agent/list` combines the last published Provider availability with current
Computer reachability. Installing or removing a CLI on the Worker's existing
`PATH` can leave the list stale until the Worker reloads its configuration,
publishes a definition change or reconnects. Use `agent/read` for the current
definition or `agentProvider/list` for default launch commands.

An unavailable entry in `agentProvider/list` may carry `unavailableReason`.
Older Workers omit it. Ready entries omit it as well. Settings can inspect any
entry, while creation requires an available provider. The default route checks
the original CLI on the Worker PATH, even when a cached adapter exists.
Discovery, adapter installation and launch share the filtered executable path
captured at Worker startup from configured entries, account shell discovery
and the inherited PATH. Restart after adding a new directory to the shell PATH
or creating a previously missing directory. A saved Agent's explicit launch
PATH takes precedence for its availability check and launch.
Personal Desktop, TUI and standalone Workers check missing npm adapters at
startup and every 15 minutes in the background. The Worker prefers PATH and
publishes pinned adapters under `$TALOS_HOME/tool-bin/acp`. Explicit launch
commands bypass managed discovery. Antigravity uses the built-in `agy acp`.

### Personal Agent writes and recovery

Agent management is coordinated by the Server for every Computer. AgentRef keeps the public Computer identity across management calls.

`agent/create` and `agent/update` return `AgentInfo` after the Worker
definition and the Worker presentation metadata are both confirmed. Read `summary` and
`definition` under JSON-RPC `result.data` or HTTP `data`. Clients
consuming the earlier development response must remove the intermediate
`agent` lookup. `agent/delete` returns the deleted identity after the Server
retires the confirmed Worker deletion. Failures use the standard API error
envelope.

The Server checks the caller's metadata revision under the Computer's
inventory guard before reserving the name or mutating the Worker definition.
An omitted or null `expectedMetadataRevision` requires that the caller has
no metadata record for the Agent. A stale metadata revision returns
`conflict` before either write.

A lost reply or storage failure can leave the outcome unknown because the
Worker publishes its YAML separately from its presentation metadata. The
Server retains the Agent binding and the normalized name for uniqueness.
Keep the same Computer and Agent ID when retrying a create. Retry with the
original fields and revisions. When only the definition write succeeded, the
Worker recognizes identical fields before checking the definition revision.
The Server can then finish the binding and Worker presentation writes. When both writes committed, an identical retry returns the existing definition and metadata without changing revisions or the fixed Session. If the retry conflicts, use `agent/read` on the same
identity to confirm the current definition and metadata before submitting
any new changes. An identical delete can finish retiring the catalog entry
after the Worker definition has already been removed.

## Standalone Worker enrollment

An authenticated `POST /v1/computers/enrollment` on the management Server takes
no parameters. Its non-cacheable data contains a secret `code` and Unix-second
`expiresAt`. Issuing a new code invalidates that account's previous code.
The authoritative control plane holds only a digest and the issuing account ID
for ten minutes. A Server restart invalidates pending codes. Issuance and
redemption must reach the same Server instance.

The standalone Worker calls `AgentNodeManagement.RedeemWorkerEnrollment` over
trusted TLS with the code and its display name. The control plane consumes
the code before creating a fresh outbound Computer owned by the issuer.
The Worker saves its credential and registers as `Managed`. The Server owns
the product session and sends Worker RPCs over the outbound Agent Connect
stream. The account owns the Computer. Enrollment does not provision a Talo
or give the Server control of the local systemd or launchd service.

Desktop can register its Computer as `Personal` and connect to Talos Relay
Server for remote access. TUI uses local-only registration and leaves the
Desktop lease untouched.
A failed or interrupted exchange may require a fresh code. Never log the
code or pass it in a URL.
