# Third-party Agent Providers through ACP

Status: implemented for isolated acceptance. SDK simulation and real adapter
compatibility are separate gates. Deployment requires a V2-capable adapter.

## Outcome and deployment

Run Codex, Antigravity and Pi through one ACP Provider wrapping the ACP V2 Rust
SDK. Reuse Personal Agent management, immutable Provider binding, fixed Sessions,
model selection, Workspace documents, history and Library. Accounts are already
logged in. Do not introduce another Agent product or execution framework.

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
    Boundary --> AgentAPI[Agent API]
    Boundary --> Manager[Manager API]
    Boundary --> Metrics[Metrics API]
    Manager --> Definitions[Definitions / configuration / Workspace]
    Definitions --> Assembly[Instance assembly and publication]
    Assembly --> Router[AgentRouter: assembled Agent instances]
    AgentAPI --> Router
    Router --> Harness[AgentHarness]
    Harness --> Provider[AgentProvider / AgentSession]
    Provider --> Kernel[Kernel Provider]
    Provider --> ACP[Shared ACP Provider]
    ACP --> SDK[ACP V2 Rust SDK]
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

RPC and Lib use the same Worker admission, authorization and business operations.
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
  connection.rs           # SDK connection/process ownership
  session.rs              # existing AgentSession SPI and native bindings
  configuration.rs        # native models/options/capabilities
  input.rs                # trusted context and rich input mapping
  output.rs               # standard events, outcomes and updates
  interaction.rs          # permissions and user input mapping
  binding.rs              # private native binding and precise fork anchors
  native.rs               # explicit replay and fork
  work.rs                 # task and terminal snapshots, targeted cancellation
  account.rs              # declared authentication and quota facts
agent/provider-{codex,antigravity,pi}/src/lib.rs
                          # construction and actual vendor differences
```

Split files as behavior warrants; do not create empty modules. The common Provider
implements the existing SPI once. Illustrative signatures, not a new SPI:

```rust
// talos-agent-provider-acp
pub struct AcpProvider { /* private SDK/session state */ }
impl AcpProvider {
    pub fn new(params: AcpProviderParams) -> AgentResult<Self>;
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

## Optional compilation and availability

ACP execution is opt-in at Cargo build time. The Worker library has optional
vendor dependencies. Each vendor library depends on the common ACP library, which
alone depends on the ACP SDK. Illustrative Worker features:

```toml
[features]
acp = ["acp-codex", "acp-antigravity", "acp-pi"]
acp-codex = ["dep:talos-agent-provider-codex"]
acp-antigravity = ["dep:talos-agent-provider-antigravity"]
acp-pi = ["dep:talos-agent-provider-pi"]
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

Use the V2 API of `agent-client-protocol` 5.9.0 with the locked schema
1.25.0. The SDK marks this API as preview (`unstable_protocol_v2`). Protocol negotiation, compatibility, framing and process
communication belong to the SDK, not to Talos version branches or fallback code.
Map SDK failures through existing typed errors; do not infer support from version
strings. Model discovery must not silently send a prompt or start a conversation.

One question is one Turn; a Personal Agent's subsequent input uses its fixed
Session. Harness passes existing Session/Turn context, input, events and scoped
control. Provider creates/resumes the native Session, calls SDK operations and
maps their output. Required admission persistence precedes execution startup.
Keep the admission/events/settlement contract intact.

A waiting invocation releases its finished event stream while retaining only
Provider-private interaction state. An inspection handle alone cannot resume an approval.
The Provider must still hold the matching responder or support durable continuation.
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
- `model/list` scopes discovery to a Computer and Agent, optionally a Session.
  A live native option set takes precedence over SDK discovery. The client uses
  the same selector for typed choices and switches. `ModelSelection.agentOptions`
  retains opaque IDs and typed values. An empty map requests native defaults.
  No synthetic LLM entry is required. `agentInput` declares supported attachments
  independently. Native Sessions use their advertised settings for permissions.
- `session/activity` and `POST /v1/sessions/:session_id/activity` use the existing
  authorized Session route. The action is one of `backgroundWork`, `cancelWork`
  (kind and exact ID), `nativeHistory` or `accountStatus`. The caller cannot
  supply an arbitrary native Session ID. The UI reads private history and account
  facts on demand. Activity previews are bounded and do not replace the journal.
- Personal Agents retain one fixed Session without a project binding. Fork applies
  to eligible ordinary Sessions only. It needs the native capability and a verified
  end-of-Turn cursor. Explicit replay requires an idle Session and does not import
  messages into canonical history. Private bindings under `$TALOS_HOME/data/acp`
  contain native coordinates, cwd and anchors. No credentials or transcripts.

## Capability coverage

Map every existing upper-level operation through its owning API. Extend a shared
contract only for a concrete missing business operation with a real caller. Reuse
domain types; no independent native RPC suite or JSON-encoded model selectors.

| Area | Mapping and limits |
| --- | --- |
| Models/configuration | One client interaction; normalize discovered options, selected model and applied values in Provider |
| Sessions | Create, resume, close, clear and native Fork where supported |
| History/artifacts | Canonical history, explicit native history, authorized resources and shared Library |
| Input/output | Negotiated file, image and audio input. Ordered chunks, replacements, diffs, embedded text and resource references. No video input or binary output import |
| Interactions | Native option IDs and single-field text, choice or boolean forms. Unsupported constraints and multi-field forms are rejected |
| Work/terminals | Observe tools, terminals and child Sessions. Cancel only an advertised, active item. No general host shell API |
| Usage/account | Reported token usage, authentication and quota meters. Omit private identity, raw diagnostics and inferred subscription information |
| Auxiliary operations | No explicit compaction, Kernel skill selection or Dream formation through ACP. Reuse Workspace Memory reads. Worker assembly reserves built-in title generation and automatic Memory reflection for Kernel to avoid sending external transcripts to another LLM |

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
