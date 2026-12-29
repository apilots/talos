# Worker business modules

Status: implemented

## Problem and scope

Worker execution, local management and Provider assembly already exist. Their
ownership is spread across talos-worker, the product service package and the
RPC adapter. WorkerHarness directly calls Kernel-specific operations. This
change relocates existing implementations behind Worker-owned business APIs.

Personal Agents retain the behavior described in feat-064. Third-party ACP
execution remains a separate delivery. This design does not add routing
strategies or replace execution persistence and recovery.

## Ownership

| Owner | Responsibilities |
| --- | --- |
| Server | User authorization, Worker discovery and connections, PA catalog and presentation metadata, managed names, Session management projections, cross-Worker collaboration |
| Worker Agent API | Execution, input, approval response, cancellation, Session lifecycle and canonical execution reads |
| Worker Manager API | Agent definitions, configuration, Workspace, plugin and MCP management |
| Worker Metrics API | Existing local health, system and execution observations |
| AgentDefinitions | Definition validation, YAML persistence and revision checks |
| AgentRouter | Agent ID to live execution instance lookup and publication |
| Agent Harness | Shared admission, Workspace binding, lifecycle, execution journal and recovery |
| Agent Provider | Implementation-specific execution, native resources, configuration and capability mapping |

The Server's management record and the Worker's executable definition have
separate owners. Shared fields use existing AgentRef, definition and execution
models. Canonical execution facts remain Worker-owned; Server observations are
projections.

## Modules and public APIs

talos-worker exposes Agent, Manager and Metrics public entry methods from its
composition root. Existing direct Worker methods are retained where a handle
would only add an empty wrapper. Manager groups agents, configuration, Workspace, plugins and MCP operations.
Each API delegates to its owning business module through that module's public
methods. RPC and library entry points share these same business implementations.

Internal concrete owners use concise names such as AgentDefinitions and
AgentRouter. The shared AgentRouter implementation lives in the existing Agent
library so the RPC adapter and Worker can use one index without a reverse crate
dependency. Worker reuses it directly. A single implementation does not require a new trait. Existing
protocol and Provider SPI contracts remain genuine execution boundaries.

AgentDefinitions replaces WorkerDefinitions and owns configuration persistence.
AgentRouter owns the current callable index. Definition updates publish the
prepared runtime changes into that index. Requests resolve by Agent ID without
reloading YAML. The RPC adapter retains transport identity and encoding concerns.

Workspace management and execution binding share the existing Workspace
implementation. Agent-private roots, project directories and Worktrees retain
their distinct semantics and existing authorization.

## Dependencies

Server business code accesses Workers through the standard Worker API. It does
not access Worker definition containers, runtime instances or Provider objects.

Worker business modules do not depend on product management services. Existing
configuration and Worker environment implementations move to their Worker
owners. Reusable lower-level services stay in focused common libraries when
both sides genuinely use them. Shared models and protocols do not import either
product or Worker composition.

The composition root knows concrete implementations and assembles them. Public
API handles and Provider operation ports hide those implementation types from
callers. A generic service container is not used to relocate the dependency.

## Execution contract

The public execution path is Agent API -> AgentRouter -> AgentHarness ->
AgentProvider. A user request creates a Turn; later PA requests reuse its fixed
Session. AgentRunParams carries standard input, Agent/Session/Turn identities,
Workspace and project directory, model, permissions and trusted tree identity.
The Harness binds context and records admission before execution consumes its
start permit. Provider.session acquires or reuses the handle and AgentSession.turn
executes it. AgentRunExecution retains admission, events and settlement. Provider
results preserve completion, failure and waiting-for-input semantics.

The existing generic Harness<P> is the single AgentHarness implementation.
WorkerHarness and LocalExecutionHarness decorators are removed. Their operations
are checked against existing Harness capabilities first; duplicated admission,
recording, replay, input, cancellation and lifecycle logic is deleted. Any genuinely
missing persistence behavior is integrated into the owning Harness module using
the same execution state. AgentRuntime is assembly metadata, not another
AgentHarness wrapper. No additional business execution layer, Provider operation
API, route index or speculative routing strategy is added.

## Provider boundary

Provider selection and Kernel-specific preparation stay inside Provider assembly.
The common Worker Harness must not hold KernelAgentProvider, construct Kernel
operation parameters or directly reload Kernel configuration. Existing Provider
SPI is extended only for required operations currently bypassing it. Unsupported
operations return the standard unsupported result.

Talos owns execution recording, authority checks and journal reconciliation.
Provider implementations map the standard context into their execution engine.
Existing operation control, cancellation and Session resource ownership apply to
maintenance and configuration operations too.

## Composition and changes

Worker construction opens existing stores and resources, loads definitions,
prepares Provider-backed instances, publishes AgentRouter entries, then exposes
Agent, Manager and Metrics handles. Shutdown drains ingress and execution before
closing owned resources.

Management writes retain the existing prepare, persist and publish ordering.
Validation and runtime preparation finish before persistence. Publication uses
the existing prepared-change mechanism. Updating configuration preserves active
Turn settlement, retained Session identity and historical definition binding.

Agent creation follows Manager -> AgentDefinitions and Provider assembly ->
persisted definition -> runtime publication. Execution follows Agent API ->
AgentRouter -> common Harness -> Provider SPI. Metrics queries do not execute
Agents or mutate definitions.

A missing local invocation does not prove that a journal-active Turn is orphaned.
Interrupted recovery stays behind existing namespace or Session ownership locks.
The Harness handles its live invocations and exact waiting-input cancellation.
Tests use scripted Provider/Session implementations directly; they do not turn
mock Coordinator execution streams into a second Provider execution lifecycle.

## Verification

Run focused Nextest coverage for definition CRUD, reload, routing, execution
replay, input, cancellation, child Sessions and Worker lifecycle. Reuse existing
app-server and registered Worker acceptance scenarios. Exercise both library
and RPC entry points with separate TALOS_HOME directories under .tmp.

Keep formatting, generated protocol checks, dependency checks and Git hooks
enabled. Review actual dependencies and direct calls, not only module names.
The final audit must identify any remaining product-service dependency and
explain the public lower-level contract involved. Independent review checks
unnecessary wrappers, duplicate indexes and speculative interfaces.

The preview conversion helper is shared by product file reads and Worker
preview delivery. It is extracted to a focused file-preview library because
the existing filesystem library is below the shared model dependency and
cannot import those types without a crate cycle.

## Risks

Configuration publication and shutdown must preserve existing ordering. Moving
modules can create crate cycles or accidentally expose private implementation
types. Resolve these by correcting ownership or extracting the specific shared
model/capability, while retaining a single business implementation.

## Public boundary audit

The generic Harness resolves and validates upstream LLM selections against the
Talos catalog. This is shared execution policy; Kernel accepts the resulting
selection. It does not require another Provider model-resolution layer.

| Entry | Production use and boundary |
| --- | --- |
| `TalosWorker::config` | Registered/RPC host assembly only; crate-private. |
| `create_llm_provider` | Worker construction and configuration validation; crate-private. |
| `memory_progress_store` | No callers; removed. Kernel retains its private implementation. |
| `config_service` | Removed getter; configuration callers use `manager().config()`. |
| `execution_store` / `tool_registry` | Cross-crate lifecycle/MCP regression inspection only; public only with the `test-support` feature. RPC wiring uses the Worker-owned store internally. |
| `prepare_mcp` | Worker construction/reload internally; exported only with `test-support` for the credential-status regression. |
| `browser` | Application/registered host backend selection and ordered resource shutdown; retained composition API. |
| `plugin_manager` | Registered host authorization and ordered MCP shutdown; retained composition API. Business handlers use Manager/WorkerEnvironment. |

`talos-base` enables `test-support` only as a development dependency. Production
builds do not expose these inspection hooks. No separate test facade is added.

AgentRouter owns the single callable index; AgentDefinitions retains preparation
and publication state, not a second dispatch map. AgentRuntime has no execution
forwarder. Harness services are used for binding, configuration/admission gates,
workspace locking/preparation, terminal memory observation, title generation,
resource-binding release and workspace memory access. These collaborators stay
injected at assembly; they do not become another business layer.

Manager and Workspace keep private state. The few crate-visible Workspace fields
are written by Manager's assembly builders only, not by request handlers. MCP
and plugin management share their existing transaction/publication owner. Neither
case warrants a second container or an interface wrapping the same operations.

Existing direct Provider fixtures and lifecycle/recovery tests remain: their
assertions cover observable behavior. This audit adds no forwarding, naming or
architecture-only tests.

The Desktop resource-preview acceptance run exposed a concurrent SQLite lock
upgrade during Worktree completion. The existing transaction now writes its
receipt before reading retirement and publishing the binding. All three changes
still commit or roll back together; no retry layer or extra state is introduced.

## Workspace identity and memory

User and Agent workspaces share the same document and memory mechanisms. Manager
resolves the optional Agent target through AgentDefinitions and binds the existing
effective Workspace to the shared document service. No caller supplies disk paths.
The only distinction is the trusted workspace root. IDENTITY.md owns identity text;
YAML definitions and Session snapshots no longer duplicate it. Kernel uses its
existing bootstrap loader on every Turn. The Agents editor uses the existing
Workspace Docs API for creation, editing and copying identity content. MEMORY.md
is previewed in Agent details without an editing control.
