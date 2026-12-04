# Public API conventions

Use when changing public DTOs, wire contracts, or integration behavior. Apply the wire rules to the current App Server protocol; other public APIs still require the compatibility review below.

## Domain objects and extensions

- Name types for domain concepts rather than vague `Item`, `Details`, or `Content` containers. Shared fields belong on the main object and variant-specific fields on typed variants.
- Public fields need reachable management paths; mark intentionally incomplete fields reserved or experimental.

## App Server and JSON-RPC

- Add API surface only to the current major protocol version. Export its request, response, and notification types into the corresponding TypeScript/schema namespace.
- Name DTOs by their owning boundary: Service/Gateway/SDK use `*Request` / `*Response`; JSON-RPC uses `*Params` / `*Response` / `*Notification`; Coordinator, AgentHarness, AgentProvider, and AgentSession SPI use `*Params` / `*Result`. Do not duplicate the same semantic object under multiple suffixes; rename it when ownership changes instead of retaining alias pairs.
- Method names use singular `<resource>/<method>`, such as `thread/read` or `app/list`.
- Wire fields and enum strings use `camelCase`. A configuration API may mirror `snake_case` config keys with an explicit explanation. Keep Rust serde and TypeScript renames and tagged-union tags identical and explicit.
- Use `String` IDs at API boundaries and parse internally. Timestamps are integer Unix seconds (`i64`) with Rust field names ending in `*_at`, such as `created_at`.
- Current-version optional payload fields must not use `skip_serializing_if = "Option::is_none"`. A client request with empty params may explicitly use `Option<()>`.
- Define optional versus nullable semantics for each optional client request field. Use `Option<Vec<T>>` or `Option<HashMap<K, V>>` for optional collections; do not conflate omitted and empty values through `serde(default)`.
- For request booleans whose omission means false, prefer `#[serde(default, skip_serializing_if = "std::ops::Not::not")]` over `Option<bool>`.
- Mark experimental APIs explicitly; field-level experiments must be inspectable by schema/runtime checks.
- New list methods default to cursor pagination: request `cursor` and `limit`, response `data` and `next_cursor`.

## Worker registration

Registration uses the `NodeType` enum in `params.type`. A personal Talos Computer
uses `NODE_TYPE_PERSONAL` and a Worker managed by Talos Server uses
`NODE_TYPE_MANAGED`. The declaration stays fixed across re-registration.
Node mode still describes attachment as `embedded` or `remote`. Upgrade the
Server and its Workers together. Registration messages are exchanged over gRPC.
Database migrations handle persisted state during upgrade.

## Model reasoning effort

`ReasoningEffort` preserves `light`, `medium`, `high`, and `xhigh`, and adds a
separate `max` value. Models must explicitly include `max` in `reasoning_efforts`
before it is selectable; omitted declarations retain the previous four levels.
The protobuf values remain 1 through 4 with `max` assigned 5. Configuration,
selection persistence, transports, generated SDKs and provider requests preserve
the selected value. Upgrade clients and Workers together before selecting Max.
Provider aliases do not imply an independently advertised product level.

## Compatibility review

- When public objects or behavior change, inspect affected app-server, JSON-RPC, HTTP, SDK, CLI, configuration, session recovery, raw events, frontend/TUI events, and plugin integrations. Widen the review for shared-layer changes; experimental APIs with external callers still require compatibility review.
- Explain compatibility effects of removed/renamed fields, defaults, error codes, notification order, and state transitions. Update affected docs, README files, schemas, and examples with API behavior changes.

Run the owning generators and update build inputs as described in [Generated artifacts](DEVELOPMENT.md#generated-artifacts).


## Execution capture capacity

Sealed execution capture metadata is limited to 1 MiB, and individual execution
events to 2 MiB minus the 1 KiB page-envelope reserve. Store admission and
protobuf encoding and decoding use the same protocol constants. Workers and execution-history consumers must be upgraded
together to transfer captures above the former 256 KiB boundary. The existing
2 MiB page bound continues to apply to the complete encoded page.

## Personal Agent Session binding

StartTurnRequest.agentId selects an exact definition together with nodeId only
when creating a Session. Existing Sessions reject a different Agent identity.
SessionInfo exposes its persisted agentId; Session list filtering occurs in Store.
The internal start-command fingerprint preserves main's existing nine-field order
when agentId is null and appends a non-null agentId. Public payloads retain explicit
null semantics. This does not alter ModelSelection or migrate stored receipts.

### Personal Agent directory activity

`agent/list` reads the requesting user's fixed Session timestamp (`activity.lastActivityAt`, Unix seconds). The directory orders by Session activity before cursor pagination,
using definition creation time for Agents without a conversation. Definition
reads and saves return null activity and do not read execution history. This
is a read projection, not another persisted activity log or Worker polling API.

### Personal Agent writes and recovery

`agent/create` and `agent/update` return `PersonalAgentInfo` after the Worker
definition and the Server metadata are both confirmed. Read `summary` and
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
Worker publishes its YAML separately from the Server's metadata transaction.
Keep the same Computer and Agent ID when retrying a create. Retry with the
original fields and revisions. When only the Worker write succeeded, the
identical Worker request reuses the committed definition and the Server can
complete its write. If the retry conflicts, use `agent/read` on the same
identity to confirm the current definition and metadata before submitting
any new changes. An identical delete can finish retiring the catalog entry
after the Worker definition has already been removed.
