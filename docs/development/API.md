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

Upgrade clients and execution runtimes together before selecting Max. Provider aliases
reuse the advertised reasoning option.

## Subagents

`spawn_agent` accepts an optional `modelSelection` with a `modelRef` (provider
and id) and optional `reasoningEffort`. Omit the selection to inherit the
calling session's effective model and effort. An explicit model without an
effort uses that model's default. Invalid selections fail before child creation.
The runtime advertises configured model identities and supported efforts in
the tool description.

Use `{"type":"directChild","name":"review"}` for a direct child or
`{"type":"descendant","path":"/root/review/api"}` for a descendant by path.
These targets work with `send_message`, `wait_agent`, `interrupt_agent` and
`followup_task`.

Subagents can also use `send_message` with `{"type":"parent"}`.
The runtime resolves the immediate parent from the stored
tree and delivers the report to its current running Turn. It never starts an
idle parent. The report includes the sender's canonical path and is untrusted
data. The Kernel treats the report as runtime context and does not expand
skill mentions in it. Runtime-assigned message IDs beginning with
`msg_subagent_report_` keep these entries visible in the transcript and out
of the user's composer history. The acknowledgement's `turn` identifies the recipient, while `subagent`
identifies the child. A report can wake `wait_agent` before the selected child
finishes. Check the snapshot's outcome and wait again if needed.

`session/subagents` and `GET /v1/sessions/{sessionId}/subagents` page through
a primary session's descendants, active first. Each entry includes the child
reference, effective model selection, status and status timestamp. The same
actor can read child history, active turn and timeline under the parent's
access checks. Delegated children remain outside ordinary session management and direct
turn submission. Set `sides=true` to list only the owner's current Side
children. Omit it to keep the delegated view. Filtering precedes pagination.

## Swarm owner controls

Route `swarm/start`, `swarm/list`, `swarm/get`, `swarm/board/list` and `swarm/decide` through the selected Computer. Require the authenticated owner of the source Session. Pass both displayed revisions and a stable request ID for each decision. An owner start saves a reviewable plan. Confirmation reserves assignments atomically and wakes the host after commit. The host admits ready members one at a time through Harness. Read `swarm/get` for current state after replaying a decision. [Swarm contracts](../../spec/feat-068-swarm-agent-teams/contracts.md#implemented-controls) describe the request lifecycle and the read-only board. Never use artifact publication credentials for owner actions.

## Session list pagination

Session lists order by descending `lastActivity` and ascending Session ID for ties.
Pass the returned `nextCursor` unchanged as `after` with the same filters and no
offset. An absent cursor marks the final page. The sidebar queries pinned Sessions
separately, uses `pinned=false` with `withoutProject=true` for ordinary chats, and
uses `pinned=false` with `projectId` for each expanded project.

## Session messages

Use `session/send` or `POST /v1/sessions/{sessionId}/send` with `sessionId`,
`clientRequestId` and a tagged `input`. A text input has `type: "text"` and
`text`. A forward has `type: "forward"`, `turn` and `messageId`. Both Sessions
must belong to the caller on the same Computer. Reuse the same request ID and
payload after a lost response. The runtime returns the destination `messageId`
and `turn` on acceptance. Completion is observed through the usual timeline.

Interactive `session/get` and `session/history` requests wait for a sleeping
Talo to wake. Background refreshes send `passive: true` to read only from
an already running runtime without extending its idle deadline.

A completed Turn can include multiple `sessionInputs` in `session/history`.
Each pairs its destination message ID with the original message ID and the
roles of the author and sender. Source Session and account IDs stay private.

## Side chats

Use `session/sideChat` or `POST /v1/sessions/{sessionId}/side-chat` on the
selected Computer. The body carries the Standard Kernel root `sessionId`
and a tagged `action`. Only the root owner can manage these discussions.

| Action type | Fields | Result |
| --- | --- | --- |
| `ask` | `sideId` (null to create), `clientRequestId`, `input` (AgentUserInput), optional `modelSelection` and `userPermissionMode` | Child Turn reference |
| `startMain` | `sideId`, `clientRequestId`, `text` | Parent Turn reference |

Both actions return an `AgentTurnRef` with `sessionId` and `turnId`.
List Sides with `session/subagents` and `sides: true`. Each entry includes
`modelSelection` and a `side` object with `title` and `effectiveMode`.
Stop the exact child Turn through `turn/interrupt`.

On creation, omitted settings inherit the root's model, reasoning effort and
effective permission mode. Later messages keep the Side's own settings.
Explicit model selections must match the Computer's Kernel catalog.
The retry identity includes the ordered input and both overrides.

Use the standard input builder for text, skills and files, including images.
Side runs with the ordinary Kernel tools and shares the parent's checkout.
Address queue operations and Turn input, including approval responses, to
the child ID. Delegated children remain under agent control.

The first question requires a running or completed root Turn. Retry a lost
response with the same request ID and unchanged action. Observe the returned
child through the existing history, active Turn and timeline APIs. Each
question reads bounded visible progress. Stop running Sides before clearing
the root. A clear invalidates its old Side chats.

Submit ordinary questions, requests to share and replies to proposals with
`ask`. The model interprets the owner's intent. It can send a requested
decision directly and must ask first for its own suggestions. Use
`send_message` targeting `{"type":"parent"}` when the
parent is running without pending input and collaboration is enabled.
Reports retain their canonical path and untrusted-data treatment. An
`accepted` response acknowledges the Side question. Check the tool result
for delivery to the parent.

Only `startMain` can start an idle parent. It requires the same history
generation and an idle target
at admission. Never append to a concurrent Turn or switch actions automatically.
Keep the draft when the target changes, needs input or is stopping. Retry
an uncertain submission with the same action, request ID and text. The
`shared` response acknowledges admission. Observe completion on the parent.

## Compatibility review

Review affected callers and replay paths for changes to fields, defaults, errors,
ordering and state transitions. Test the value across each changed boundary.
For errors, see [Error handling](DEVELOPMENT.md#error-handling).

## Execution capture capacity

Upgrade runtimes and execution-history consumers together before transferring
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
is a read projection, not another persisted activity log or runtime polling API.

`agent/list` combines the last published Provider availability with current
Computer reachability. Installing or removing a CLI on the Computer's existing
`PATH` can leave the list stale until the runtime reloads its configuration,
publishes a definition change or reconnects. Use `agent/read` for the current
definition or `agentProvider/list` for default launch commands.

An unavailable entry in `agentProvider/list` may carry `unavailableReason`.
Older runtimes omit it. Ready entries omit it as well. Settings can inspect any
entry, while creation requires an available provider. The default route checks
the original CLI on the Computer PATH, even when a cached adapter exists.
Discovery, adapter installation and launch share the filtered executable path
captured at startup from configured entries, account shell discovery
and the inherited PATH. Restart after adding a new directory to the shell PATH
or creating a previously missing directory. A saved Agent's explicit launch
PATH takes precedence for its availability check and launch.
Personal Desktop, TUI and standalone `talos-server` hosts check missing npm adapters at
startup and every 15 minutes in the background. The runtime prefers PATH and
publishes pinned adapters under `$TALOS_HOME/tool-bin/acp`. Explicit launch
commands bypass managed discovery. Antigravity uses the built-in `agy acp`.

### Personal Agent writes and recovery

Agent management is coordinated by the Server for every Computer. AgentRef keeps the public Computer identity across management calls.

`agent/create` and `agent/update` return `AgentInfo` after the Computer
definition and presentation metadata are both confirmed. Read `summary` and
`definition` under JSON-RPC `result.data` or HTTP `data`. Clients
consuming the earlier development response must remove the intermediate
`agent` lookup. `agent/delete` returns the deleted identity after the Server
retires the confirmed deletion. Failures use the standard API error
envelope.

The Server checks the caller's metadata revision under the Computer's
inventory guard before reserving the name or mutating the Agent definition.
An omitted or null `expectedMetadataRevision` requires that the caller has
no metadata record for the Agent. A stale metadata revision returns
`conflict` before either write.

A lost reply or storage failure can leave the outcome unknown because the
runtime publishes its YAML separately from its presentation metadata. The
Server retains the Agent binding and the normalized name for uniqueness.
Keep the same Computer and Agent ID when retrying a create. Retry with the
original fields and revisions. When only the definition write succeeded, the
runtime recognizes identical fields before checking the definition revision.
The Server can then finish the binding and presentation writes. When both writes committed, an identical retry returns the existing definition and metadata without changing revisions or the fixed Session. If the retry conflicts, use `agent/read` on the same
identity to confirm the current definition and metadata before submitting
any new changes. An identical delete can finish retiring the catalog entry
after the Agent definition has already been removed.

## Computer enrollment

Authenticated Computer creation issues a one-time credential used by
`POST /v1/connections/register` and outbound WSS Relay to `talos-connections`.
Desktop registers its local Computer as `personal` (`NodeType::Personal`) and
connects to `talos-connections` for remote access; standalone `talos-server`
nodes register as `managed` (`NodeType::Managed`). TUI uses local-only
execution without claiming the saved Desktop lease. Never log enrollment
credentials or pass them in a URL.
