# Third-party Agent Providers through ACP

Status: the shared Provider runs V2 and supports SDK-negotiated V1 for
Antigravity and Pi. The real Agy probe verified negotiation only. Pi completed
V1 Turns through the community adapter with both a loopback stub and DeepSeek Flash. Codex and
Claude Code have completed V2 Turns.

## Outcome and deployment

Use one ACP Provider built on the official Rust SDK. Prefer V2. Allow V1 only
for the Antigravity and Pi launch profiles when the SDK negotiates it.
Users define Agents in the Agents view. Each definition binds an Agent
Provider at creation. Reuse existing model selection, Workspace documents,
history and Library. Accounts are already signed in. Invoking an Agent by
mention from another conversation is outside this change.

Third-party Agent hosting is supported only on personal-computer Workers. Cloud
Server and cloud Worker builds do not enable ACP execution. Server may manage and
route to a personal-computer Worker without containing ACP or vendor execution
code. Build capability belongs to the executing Worker, not to the Server's host.

## Layers and ownership

```mermaid
flowchart TB
    Client[Clients] --> Gateway[Gateway: transport and public API adaptation]
    Gateway --> Service[Service: product and management use cases]
    Service --> Coordination[Coordinator / Server routing / Control Plane]
    Coordination --> Boundary[Worker API: RPC or Lib]
    Boundary --> AgentAPI[Agent API · WorkerExecution]
    Boundary --> Manager[Manager API]
    Boundary --> Metrics[Metrics API]
    Manager --> Definitions[Definitions / configuration / Workspace]
    Definitions --> Assembly[Instance assembly and publication]
    Assembly --> Router[AgentRouter: assembled Agent instances]
    Manager -->|Session activity and model catalog| Router
    AgentAPI --> Router
    Router --> Harness[AgentHarness]
    Harness --> Provider[AgentProvider / AgentSession]
    Provider --> Kernel[Kernel Provider]
    Provider --> ACP[Shared ACP Provider]
    ACP --> SDK[Official ACP Rust SDK]
```

| Module | Responsibility |
| --- | --- |
| Gateway | HTTP/App Server ingress, authentication integration, request/response and stream adaptation; call Service APIs |
| Service | User-facing management, ownership and names, Session management, coordination of Worker operations and management projections |
| Coordinator / Server router | Resolve the owning Worker and forward through its standard ports; no local Agent selection or vendor interpretation |
| Control Plane | Worker registration, access, availability and infrastructure lifecycle |
| Server Store | Management metadata and product projections; no authority over Worker-local execution files |
| Worker Agent API | Execute, input, cancel, Session operations and execution reads through one business implementation |
| Worker Manager API | AgentDefinitions, configuration, Workspace and resources; assemble and publish instances |
| Worker Metrics API | Worker observations through its existing domain API |
| AgentRouter | One Agent ID to assembled execution-instance index within the Worker |
| AgentHarness | Admission, trusted context, lifecycle, input/cancel and canonical execution persistence/replay |
| ACP Provider | Map the existing Provider SPI to the SDK; own native bindings and vendor execution resources |
| Vendor library | Construct the common Provider and contain demonstrated vendor-specific behavior |

Gateway already occupies a separate top-level directory above Service. The
application composition root wires these modules; it is not an extra request
processing layer. An API may call the services in its own domain. Server product
coordination may persist management projections, but must not perform Worker
execution or reach into its private lifecycle state. Server routing selects a Worker;
AgentRouter selects an assembled Agent inside that Worker. They are distinct.

RPC and Lib share one WorkerExecution for authorization, leases and Session
ownership. Clear retries hold the same reservation as Clear. Fork reserves its
target before the Harness copies history. The Harness admits native replay only
on idle Sessions. Work inspection and targeted cancellation remain available
during a Turn. AgentDefinitions owns configuration and publication only.

Declare product methods in the Gateway manifest and Worker operations in the
generated protocol routes. The activity encoder checks the existing execution
page budget before returning a response over the shared Worker connection.

Lib is not permission to access Worker internals. No Server/Gateway dependency on
Kernel/ACP implementations, vendor Sessions, YAML locks or Workspace file owners.
Composition may construct a local Worker through its supported construction API.

## Source layout and dependency direction

```text
talos-rs/crates/
  common/
    agent-api/                 # canonical Agent messages and events
    agent-protocol/            # existing shared Worker ports and execution contracts
    agent-pb/                  # generated wire types
    agent-client/              # shared transport/proxies; no concrete Harness owner
    run-control/               # shared task/cancellation and runtime Session fences
    ...                        # existing types, errors, filesystem, etc.
  agent/
    harness/                   # existing talos-agent: Harness + Provider SPI
    kernel/                    # existing Kernel implementation
    store/                     # Worker execution journal, Memory index and recovery storage
    provider-kernel/
    provider-acp/
    provider-codex/
    provider-antigravity/
    provider-pi/
    provider-claude/
  orchestration/
    service/                   # Server/product use cases
    coordinator/
    router/                    # Server-to-Worker routing
    control-plane/
    store/                     # management/product store
  gateway/
    core/
    http/
    app-protocol/
    app-server/
    relay-server/
  app/
    talos-worker/              # Worker APIs, assembly and server-side RPC adapter
    talos-base/                # application composition
```

Directories group responsibilities; they do not add runtime layers. Preserve
existing Cargo package names when moving libraries. `agent/store` contains the
existing Worker-owned execution storage, not a second journal implementation.
Shared means used across business boundaries, not merely used by several files:
Provider internals stay within the Agent domain.

Canonical Agent events and messages live in `talos-agent-api`. Product DTOs live in
`talos-types`. Shared execution ports and context live in `agent-protocol`. None of
them import Worker, Service, Harness or vendor implementations.
Use existing canonical definitions rather than copying/redeclaring types. Pure
shared reducers and resource contracts belong with those shared contracts. An RPC
adapter with concrete Harness/Worker dependencies belongs on the Worker side, not
in the common client. Concrete adapters implementing tool/browser interfaces also
belong with their consuming Worker integration, not in the common transport core.
Generated types continue to use their existing generator.

Allowed direction: Gateway -> Service -> shared Worker ports; Worker -> Agent
libraries; vendor library -> ACP Provider -> SDK; all may use lower shared modules.
Agent libraries never call Server Service or its management Store. Worker execution
storage remains on the execution side. A shared-home runtime Session fence lives
in `common/run-control`: embedded product coordination and Worker ingress reuse
the same owner to cover queued scheduling, admission and settlement without a
race. This primitive contains no Worker/Provider implementation. Product scan
policy stays in Service. It does not grant or represent a remote execution lock;
remote execution remains authorized and fenced by the Worker API. Do not replace
a lifetime fence with a momentary idle-state read or add a distributed lock API.
Shared clients never import the
concrete Harness to implement a network proxy. Avoid compatibility wrappers added
only to preserve old imports.

## ACP library and interfaces

```text
agent/provider-acp/src/
  lib.rs                  # AcpProvider and construction parameters
  connection.rs           # SDK negotiation, process ownership and Session routing
  v1.rs                   # V1 client, typed field conversion and prompt completion
  session.rs              # existing AgentSession SPI and native bindings
  session/turn.rs         # prompt delivery, acknowledgements and native events
  configuration.rs        # native models/options/capabilities
  permissions.rs          # apply launcher mappings to advertised Session modes
  prompt/                 # authorized input, Session instructions and Workspace updates
  output.rs               # standard events, outcomes and updates
  interaction.rs          # permissions and user input mapping
  binding.rs              # private native binding and precise fork anchors
  native.rs               # explicit replay and fork
  work.rs                 # task and terminal snapshots, targeted cancellation
  account.rs              # declared authentication and quota facts
agent/provider-{codex,antigravity,pi,claude}/src/lib.rs
                          # construction and actual vendor differences
```

Split files as behavior warrants; do not create empty modules. The common Provider
implements the existing SPI once. Illustrative signatures, not a new SPI:

```rust
// talos-agent-provider-acp
pub struct AcpProvider { /* private SDK/session state */ }
impl AcpProvider {
    pub fn new(params: AcpProviderParams, permissions: PermissionMapping) -> AgentResult<Self>;
    pub fn with_v1_fallback(params: AcpProviderParams, permissions: PermissionMapping) -> AgentResult<Self>;
}
impl AgentProvider for AcpProvider {
    type Session = AcpSession;
    // start and shutdown own the shared connection under Harness task control.
    // model_catalog discovers options without a prompt. session binds a handle.
}
impl AgentSession for AcpSession {
    // turn consumes the admitted input. has_live_continuation checks the exact action.
    // cancel_waiting revokes live work. activity reads or cancels scoped work.
    // fork requires an exact anchor. clear and close release native state.
}
// each vendor library: configure and return the same implementation
pub fn create(params: AcpProviderParams) -> AgentResult<AcpProvider>;
```

Construction parameters reuse existing authorized context/resource collaborators
and ordinary launch configuration. SDK-owned objects are private. Launch arguments
and setup use configuration; add a narrow internal extension only when an actual
vendor behavior cannot be expressed by configuration and the SDK. No speculative
vendor trait, second Provider API, per-vendor execution wrapper or shared connection
registry outside this Provider. Vendor special cases do not reach Router/Harness.

Worker assembly selects the definition's Provider and constructs the existing
Harness with its execution store. Publish the prepared instance into the existing
Router. Do not add a second factory framework or another Agent index. Running a
Turn only looks up that instance; it does not reread YAML or select a Provider.

### Entrypoints

- Antigravity uses Google's built-in [`agy acp`](https://antigravity.google/docs/cli/acp/).
- Codex uses [`codex-acp`](https://github.com/agentclientprotocol/codex-acp),
  maintained under the ACP project and backed by the Codex App Server.
- Claude Code uses [`claude-agent-acp`](https://github.com/agentclientprotocol/claude-agent-acp)
  maintained by the ACP project. The definition, wire ID and feature use
  `claude`, protobuf value 5 and `acp-claude`. The launcher supplies the executable
  and native permission IDs. Credentials, upstream model routing and CLI configuration
  remain outside Talos. The isolated DeepSeek check is not a product default.
- Pi's [native RPC](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/rpc.md)
  runs behind the [community adapter](https://github.com/svkozak/pi-acp)
  listed in the [ACP registry](https://github.com/agentclientprotocol/registry/blob/main/pi-acp/agent.json).
  The default command `pi-acp` requires `pi` on PATH. Version 0.0.36 advertises
  no pre-session options. When close is supported, inspect a temporary
  unprompted Session and close it to discover `model` and `thought_level`.
  Apply the selection before sending the first prompt. A saved empty
  model ID may inherit the current model from the same Provider.
  Pi manages its settings, credentials and sessions. Switching the model left
  the isolated Pi 1.10.0 settings file unchanged. The adapter stores its own
  session map. [Pi tools](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/security.md)
  inherit process permissions. The working directory does not confine them.
  An isolated write ran without an ACP permission request. Talos can handle
  approval requests only when an adapter actually issues them.

## Optional compilation and availability

ACP execution is opt-in at Cargo build time. The Worker library has optional
vendor dependencies. Each vendor library depends on the common ACP library, which
alone depends on the ACP SDK. Illustrative Worker features:

```toml
[features]
acp = ["acp-codex", "acp-antigravity", "acp-pi", "acp-claude"]
acp-codex = ["dep:talos-agent-provider-acp", "dep:talos-agent-provider-codex"]
acp-antigravity = ["dep:talos-agent-provider-acp", "dep:talos-agent-provider-antigravity"]
acp-pi = ["dep:talos-agent-provider-acp", "dep:talos-agent-provider-pi"]
acp-claude = ["dep:talos-agent-provider-acp", "dep:talos-agent-provider-claude"]
# Corresponding dependencies are optional; ACP is absent from default features.
```

Personal-computer product entrypoints forward selected features to Worker. Cloud
Server and cloud Worker products enable none. Disabling runtime creation alone
is not sufficient: their production dependency graph must omit the SDK and all
ACP Provider libraries. Validate product builds separately because Cargo features
are additive across a build graph. Workspace membership or lockfile entries do
not imply a dependency is compiled into a product.

Keep public Provider identifiers stable across build variants. Availability is
reported through existing Worker management contracts; creation/use of an omitted
Provider returns a typed unavailable result. No Kernel fallback, replacement Agent
or silent YAML rewrite. A Server without local ACP still routes remote Agent calls
using the owning Worker's capabilities. No new build-control RPC or UI interaction.

Provider availability queries belong to Agent management. Resolve the public
Computer identity and ownership first, retain embedded configuration-management
authorization, and call the existing Coordinator/Worker management port. This
does not relax the Personal product-content boundary or its Relay requirement.
The existing definition observation carries the Worker's Provider availability
fact independently of the definition's enabled flag. The directory overlays that
observation with current node publication; it does not fan out capability RPCs
on every list request or introduce another Provider registry.

The earlier Kernel-only storage constraint was valid for the first delivery.
Expand it with a forward migration for ACP identifiers and the observation fact;
preserve applied migration checksums, existing metadata and historical definitions.

## SDK, lifecycle and persistence

Use `agent-client-protocol` 5.9.0 with schema 1.25.0. V2 is a preview API.
`Client.v2()` reports `LowerVersion` without activating a V1 client. For
Antigravity and Pi, register V2 and V1 implementations with the SDK's
[`Client.protocol_connector()`](https://github.com/agentclientprotocol/rust-sdk/blob/ba6ead7e57b622fa7bc8ceb07c9c7a93dec3ddd0/src/agent-client-protocol/src/role/acp.rs#L77-L151).
The SDK owns negotiation, reconnection and framing. Only a valid V1 selection
permits fallback. Never retry a prompt, authentication error or invalid V2
response on another protocol.

The shared Provider maps the selected client's actual operations to the existing
Session API. V1 returns a stop reason from the prompt. V2 acknowledges a user
message ID and reports completion separately. Keep these differences local to
the Provider. Expose only supported capabilities. Model discovery must not send
a prompt or create a Talos conversation.

One question is one Turn. Direct messages to a user-defined Agent reuse its
fixed Session. Harness passes existing Session/Turn context, input, events and scoped
control. Provider creates/resumes the native Session, calls SDK operations and
maps their output. Required admission persistence precedes execution startup.
Keep the admission/events/settlement contract intact.

A waiting invocation releases its finished event stream while retaining only
Provider-private interaction state. An inspection handle alone cannot resume an approval.
The Provider must still hold the matching responder or support durable continuation.
The Worker keeps the Session owner while approval requires a live responder.
Only durable continuations can transfer between processes. If an admitted reply
is cancelled or writing the waiting state fails, Harness cancels the abandoned
responder. A rejected reply leaves the pending action intact.
An expired reply releases the foreground. After a restart, the user can interrupt a
lost approval through the journal. If a live responder exists, cancel it first.

An Agent definition is a persistent route, not a permanently running process.
Provider owns process/connection lifetime under existing task controls and may
reuse a connection where supported within the authorized execution scope.
Closing one Session must not kill another. Foreground completion does not end
background work. Reuse SDK completion/cancellation semantics and existing lifecycle
owners; do not introduce a competing execution state machine or process manager.

Worker supplies `$TALOS_HOME/workspace-talos/<userId>/agents/<agentId>/` separately
from an optional user-selected project cwd. Reuse the same document loader,
IDENTITY.md, Talos-owned MEMORY.md, resource authorization and Library as Kernel.
No vendor workspace hierarchy or duplicate identity field. Provider maps trusted
context through supported SDK inputs; it does not bypass existing path owners.

Harness owns canonical execution records and recovery; Server owns management
projections. Private native Session bindings are durable recovery data, not new
Talos IDs or a replacement history store. Failed resume is explicit, never an
unannounced new Session. Native history is an explicit capability; importing it
must not fabricate canonical Talos provenance.

## Product contracts

- `agentProvider/list` and `GET /v1/computers/:node_id/agent-providers` expose
  Providers compiled into the selected Worker. This check does not run executables
  or certify installation, negotiation, account status or model availability.
- `model/list` accepts an Agent ID for the bound conversation or a Provider kind
  for authorized discovery before creation. The selectors are mutually exclusive.
  Live options take precedence over discovery. Agy and Pi can probe an
  unprompted V1 Session when options are unavailable and close is supported.
  Only successful probes are cached by launch, user and Workspace.
  An empty catalog retains the native default. Both Kernel and ACP expose
  `ModelInfo` and `ModelSelection`.
  The ACP Provider maps the opaque model ID and reasoning effort to native
  selectors. The model picker offers source selection only for multiple sources.
  `agentInput` declares supported attachments
  independently. The Server validates selections against the Worker catalog and forwards
  only explicit overrides. An unspecified mode inherits the executing Agent's
  policy, including for child Sessions. A completed Turn with a Provider-managed
  default can settle without a model ID. Skip model attribution in that case.
  After discovery, display the live model and effort for a fully inherited
  selection. Preserve explicit effort and options.
- Settings edits the selected Worker's Agent Provider defaults through the
  existing configuration API. Only creation can bind an Agent Provider.
  No composer changes this binding.
- On Kernel routes, `model/list.defaultPermissionMode` reports the default
  from the executing Worker. `SessionInfo.effectiveMode` is null for inheritance.
  Clients show the catalog default or unknown while offline. An explicit
  selection persists even if it equals the default. `session/patch` with
  `resetPermissionMode: true` clears only that override. A null mode inside
  a configuration patch still leaves the override unchanged.
- Each launcher supplies native IDs. The ACP Provider publishes their
  intersection with advertised Session modes as `model/list.permissionModes`.
  Web uses the Talos permission picker. Unsupported modes stay disabled and
  a single fixed mode is read-only. An unmapped native default remains a
  reset target even with only one mapped override. Approvals use the existing
  pending action UI.
  Agy maps only `default` and `auto`. Editing workspace files without a prompt
  (`accept-edits`) does not authorize unrestricted commands. Turbo is a process
  setting. Never add launch flags or change vendor configuration.
  Pi reports fixed Full access without sending a permission command.
- Preserve the original mode in the private binding for reset. Reject unsupported
  choices, conflicts and silent fallback before prompting. A native approval
  applies to that request only. Native Agents enforce their own sandbox policies.
- Optional `model/list.agentCapabilities` projects negotiated operations onto
  the existing model catalog. `dynamicInput` controls steering versus queueing.
  `backgroundWork`, `accountStatus` and `nativeHistory` gate Session controls.
  The Harness verifies live input support before reserving the message.
  The Worker still checks the requested action and exact work item. A supported
  operation says nothing about account health or whether work currently exists.
  The Web client refreshes the Agent catalog after streaming finishes.
- `session/activity` and `POST /v1/sessions/:session_id/activity` use the existing
  authorized Session route. The action is one of `backgroundWork`, `cancelWork`
  (kind and exact ID), `nativeHistory` or `accountStatus`. The caller cannot
  supply an arbitrary native Session ID. The UI reads private history and account
  facts on demand. Activity previews are bounded and do not replace the journal.
  A background read may resume the bound V2 Session after replay or disconnect.
  Only the new attachment's reported work and cancellation capabilities apply.
  An omitted snapshot leaves status unknown. An empty snapshot reports no
  managed tasks. If a live Talos Session loses its adapter, previously active
  IDs absent from the new snapshot have unknown status and no controls.
  A cold Worker has no previous snapshot. Never resubmit a prompt or restore an
  approval or cancellation.
- On graceful shutdown the SDK drains the adapter. Claude opts into cancelling
  listed, cancellable terminals before closing the Session, with a short grace
  period for the CLI to finish cleanup. After transport loss there is no safe
  way to stop an unreported shell by its former ACP ID.
- Direct conversations in Agents have no project binding. Fork applies to
  eligible ordinary Sessions only. A new native fork from a Worker-managed
  worktree is rejected before creating the child or publishing its history.
  An existing fork remains retryable. Fork needs the native capability and a verified
  end-of-Turn cursor. V1 and V2 retain the final identified assistant message
  only after a completed Turn. Explicit replay must advertise a forkable cursor
  immediately after that message. An anonymous boundary, missing cursor or
  revoked capability fails without forking at the latest position.
  Worker pins the source Session during native replay and fork. Replay requires
  an idle Session and leaves canonical history untouched. Both SDK versions
  stream updates. A cancelled or overflowing replay reserves its native ID
  through setup and any supported close. An unconfirmed close blocks reuse of
  that ID until disconnect. Other Sessions remain available.
  Preview stops collecting at the 2 MiB activity limit, drains
  the response and reports an oversized result. Fork retains only matching
  cursor permissions. Private bindings under `$TALOS_HOME/data/acp`
  contain native coordinates, cwd and anchors. No credentials or transcripts.
  Before reusing a live handle, the Provider checks the binding again so that
  a Clear from another Worker sharing the same home invalidates that handle.

## Capability coverage

Map every existing upper-level operation through its owning API. Extend a shared
contract only for a concrete missing business operation with a real caller. Reuse
domain types; no independent native RPC suite or JSON-encoded model selectors.

See the [ACP capability matrix](../docs-001-acp-capability-matrix/design.md)
for per-adapter limits, verified versions and outstanding work.

| Talos operation | ACP V2 | Negotiated V1 |
| --- | --- | --- |
| Model and configuration | Advertised discovery, live updates, typed selects and switches | Same for config options. Legacy mode-only controls are not mapped |
| Start and settle | Prompt acceptance, matching echo and idle | Stream updates until the prompt result supplies a stop reason. No synthetic acknowledgement |
| Input and approval | Mid-Turn input, native permission IDs and single-field forms | Native permissions and cancellation. No mid-Turn prompt or form mapping |
| Recovery | Reattach the binding. A pending approval needs a live responder | Resume when advertised, otherwise load and drain history. Never silently replace a lost Session |
| Native history and fork | Explicit replay and an exact end-of-Turn cursor for eligible forks | Explicit load and exact fork when both are advertised. Anonymous chunks receive display-only IDs |
| Tools and work | Tool updates, terminal output, child Sessions and targeted cancellation where advertised | Foreground tool updates and whole-prompt cancellation only |
| Account and usage | Advertised authentication and quota, reported idle usage | Reported prompt usage and advertised auth status. No quota mapping |
| Common inputs and output | Negotiated file, image and audio input. Inline Tool images and PDF resources | Same file checks. No video input or standalone binary assistant blocks |
| Session title | Pi uses committed user text. Other Providers use `session_info_update.title` when reported. | Same policy |
| Kernel-specific operations | No explicit compaction, Kernel skill selection, reflection or Dream | Same boundary |

When supported, the Provider appends stable Workspace instructions to the
native system prompt on create or resume. A forked child receives them on
resume. Otherwise, new or changed instructions follow the user input.
Memory changes use the same trailing resource or marked text fallback on
both paths. The binding records revisions only after successful completion.
The Provider strips injected context from history previews and proposed titles.
Pi can truncate a flattened prompt inside the Workspace block. For Pi, the
Worker derives the Talos title directly from committed user text using
`deterministic_session_title`. Other Providers use native titles when available
and fall back to the first visible input captured before context injection.
The first lookup allows 500 ms for updates after idle. Later
updates can be picked up at the next successful settlement on that attachment.
The Worker retains the proposal without making a model call. Server applies it
only to the default title of a Session with the matching visible completed Turn.

Both mappings use the Talos journal, Workspace document and Memory reads,
authorized resources and Library. A native reference alone is not a Library
artifact. Foreground Tool output can supply inline PNG, JPEG, WebP or embedded
PDF bytes. Provider checks the declared MIME type against detected bytes and
applies file count and byte limits. The active Session's authorized storage
saves each distinct file once per Turn. Canonical Tool results retain the
returned file IDs, never inline bytes. A successful non-project Turn can also
publish documents and media added by completed foreground tools. Only explicit
ACP diff additions inside the bound workspace qualify. Read final bytes once
per path, excluding links, hidden files and Talos state. File service policy
still applies. Replay, background previews and arbitrary URIs cannot import files. After local V1
failure, the Session drains updates through the outstanding prompt result
before allowing reuse. When the peer cannot close a V1 Session, a close
request conflicts until the outstanding prompt has drained.

Closing releases the attachment. Clearing removes the local binding
without claiming deletion of the vendor's history. Native approvals are live
interactions, not durable Kernel continuations.

For each Provider, record supported, explicitly unsupported and unverified
separately. Unsupported operations return the existing typed result, never Kernel
execution. Do not infer account health, subscription balance, quota or model access
from unrelated facts. Login automation is excluded. Kernel model validation remains
unchanged; do not introduce a separate Provider model-resolution framework.

## Existing implementation reuse

Reuse the current Worker API, instance assembly, Router, Harness, workspace loader,
Memory, execution journal and history/Library consumers. Existing mapping code and
SDK connection experiments are inputs to this one implementation, not parallel
runtimes. Reuse valid typed mappings and behavioral fixtures; adapt them to the
current SPI and SDK. Do not restore old protocol implementations, obsolete public
selectors or Kernel-specific host wrappers. The implementation plan owns source
revision inventory and migration steps.

## Verification contract

Exercise production Worker RPC/Lib paths using simulated processes first: complete
Turns, output, approvals/input, independent Sessions, restart/resume, background
work, exact cancellation, resources/terminals and shutdown. Verify identity/path
isolation, canonical persistence/replay, history/Library and existing Kernel
behavior. Do not duplicate SDK wire-parser or compatibility tests.

Validate personal-computer builds with one vendor and all vendors, and cloud
products without ACP. Verify actual dependency graphs and builds, not tests of
feature names. After the simulation gate, probe adapters in an isolated home without a
prompt. Report negotiated capabilities separately from authenticated Turn tests.
Use minimal low-cost prompts only for authorized, pre-authenticated acceptance.

## Worker-owned Agent Provider defaults

The selected Worker owns one optional `agent.providers` entry per kind
(`kernel`, `codex`, `antigravity`, `pi`, `claude`). The outer key identifies the
Agent runtime. Inside a model reference, `provider` identifies the model source.
For example, a Worker can set a Kernel permission while inheriting its LLM:

```yaml
agent:
  providers:
    kernel:
      permission_mode: ask_for_approval
    codex:
      model: { provider: codex, id: example-model }
      reasoning_effort: medium
      permission_mode: approve_for_me
```

1. Settings reads `config/get` with path `agentProviders` and sends
   `config/update` with a single `providerKind` and its replacement `defaults`.
   Null resets just that entry. The Server checks management access and routes
   by Computer. RPC and local calls use the same Worker Manager.
2. The Worker checks explicit choices against its model and permission catalog.
   The configuration service prepares a reload, updates that YAML entry under
   the existing file lock and publishes after a successful save. Reset needs
   no running adapter. The Web client refreshes model queries for that Worker.
3. Model selection follows explicit Session choice, Agent model override,
   Worker default, then the underlying Kernel or native default. Reasoning
   belongs to the model. Omit both to inherit. An explicit model without an
   effort means Off or native default where supported. A required effort
   cannot be omitted.
4. Explicit permissions take precedence over inherited defaults. Kernel falls
   back to its sandbox policy. ACP maps product permissions inside the Provider.
   Defaults do not grant unsupported capabilities. Inheritance stays distinct
   from an explicit Session override.

Saving defaults leaves Agent definitions, existing explicit selections, LLM
credentials and external Agent files intact. Browser preferences are neither
read nor migrated to a shared Worker.
