# Talos system architecture

[Chinese](ARCHITECTURE_zh.md)

## Purpose

This document defines the stable system boundaries of Talos. It describes the
current architecture and the extension points that should carry future work. It
is not a crate inventory or an implementation roadmap.

## Overall architecture

This ownership map expands the same long-term layers shown in the repository
README. It is not an execution sequence. `[current]` identifies implemented
boundaries; `[planned]` identifies an explicit evolution target.

```text
+--------------------------------------------------------------------------------+
| Products and integrations [current]                                            |
| Web | Desktop | TUI | Command mode | External applications                     |
+-----------------------------------------+--------------------------------------+
                                          |
                                          v
+--------------------------------------------------------------------------------+
| Client and embedded SDK capability surface                                     |
| TypeScript: Web -> Browser TalosClient | Desktop -> AppServerClient [current]  |
| Rust: TUI/command -> EmbeddedServerClient | AppServerClient [current]          |
| Language-neutral domain contract [current] | Cross-SDK parity [planned]        |
+-----------------------------------------+--------------------------------------+
                                          |
                                          v
+--------------------------------------------------------------------------------+
| Gateway and application lifecycle [current]                                    |
| HTTP / app-server / Embedded / Relay HTTP adapter -> Gateway -> TalosService    |
| Transport authentication | validation | protocol and event projection         |
| TalosService: Ordinary Provider Sessions vs Agent-dedicated primary Sessions   |
| (bound via agents.conversation_session_id) | Project | Timeline | Plugin |     |
| Host assembly in talos-base/src/assembly/ (RuntimeAgentFactory + ProviderBinder)|
+-----------------------------------------+--------------------------------------+
                                          |
                                          v
+--------------------------------------------------------------------------------+
| Turn orchestration and Agent Provider integration [current]                    |
| Service turns/ -> talos-harness (SessionGate) -> AgentHarness                  |
|   -> AgentProvider (Kernel -> LLM Provider; ACP: Codex/Claude/Pi/Antigravity)  |
|   -> AgentSession (in-memory Provider handle)                                  |
| Execution via Harness and Store      | read-only timeline/ (+ post-commit bcast)|
+--------------------------+--------------------------+--------------------------+
| Capability domains [current]                                                   |
| Cognition                | Memory, prompts, context and LLM                     |
| Action                   | Tools, Skills, MCP, policy, approval and sandbox     |
+--------------------------+-----------------------------------------------------+
| Infrastructure [current]                                                       |
| Store | Storage | Filesystem | Config | Auth | Automation | Logging            |
| timeline/: read-only Store queries + post-commit broadcast | one durable cursor|
+--------------------------------------------------------------------------------+

+--------------------------------------------------------------------------------+
| Metacognition [planned cross-cutting evolution]                                |
| Evaluation | Self-monitoring | Learning | Identity and personality             |
| Observes defined layers and changes state only through their typed contracts.  |
+--------------------------------------------------------------------------------+
```

The selected Agent Provider uses Cognition and Action capabilities in its
private reasoning and tool loop. Host owns the outbound Relay connection,
lease renewal, reconnects and shutdown. The HTTP Gateway Relay adapter
validates the delegated identity, dispatches product requests through the
local router and carries responses and media back to the connection.

## Boundary ownership

| Boundary | Owns | Must not own |
| --- | --- | --- |
| Products and integrations | First-party interaction plus higher-level application composition | Agent execution business rules |
| Client SDKs | Language-neutral product semantics, complete capability API, shared domain objects, and transport selection | Server records or UI state |
| Gateways | Transport, authentication, validation, protocol projection | Agent execution policy |
| Application service | Product lifecycle, Session/Agent authorization, and domain orchestration | Protocol envelopes, rendering, or concrete Provider crates |
| Host assembly | Runtime wiring in `talos-base/src/assembly/` (`RuntimeAgentFactory` + `&mut ProviderBinder`) | Business orchestration or Store domain rules |
| Turn orchestration and harness | Service authorizes each Turn. `talos-harness` controls admission and Provider execution | Client-specific behavior |
| User Agent | Configured `AgentDefinition` (`bound_agent_id`) and optional `agents.conversation_session_id` | Provider-private handles, Agent Provider kind, or LLM Provider |
| Agent Provider SPI | `AgentProvider` (`AgentProviderKind` / `ProviderInstanceKey`): Kernel or ACP (`Codex`, `Claude`, `Pi`, `Antigravity`) | Session ownership or durable product lifecycle |
| LLM Provider | `LlmProviderRouter` model API routing consumed inside Kernel and built-in model ops | Agent identity or Agent Provider lifecycle |
| Agent kernel | Built-in Kernel Agent reasoning and tool-loop subsystem | Other Provider implementations or durable product lifecycle |
| Cognition | Memory, bounded context, model and prompt capabilities | Product lifecycle or side-effect policy |
| Action | Tool, Skill, MCP, permission, approval, and sandbox capabilities | Agent routing or protocol projection |
| Infrastructure | Technical persistence, configuration, and observability | Product policy |
| Metacognition (planned) | Evaluation, self-monitoring, learning, identity, and personality through explicit contracts | Hidden state mutation or bypassing lifecycle and policy |

## Stable domain flow

All clients enter the same product lifecycle:

```text
HTTP / app-server / Embedded / Relay HTTP adapter
     |
     v
Gateway validation and projection
     |
     v
TalosService authorizes an ordinary Session or an Agent's primary Session
and resolves its saved Provider binding
     |
     v
talos-harness (SessionGate -> durable admission -> Provider invocation)
     |
     v
AgentHarness obtains an AgentSession from the selected AgentProvider
(Kernel -> LlmProviderRouter, or ACP Codex / Claude / Pi / Antigravity)
     |
     v
AgentSession executes the Turn. Harness records execution events through Store
     |
     v
Service delivers committed events to the Timeline and settles product effects
     |
     v
SDK clients read the Timeline and receive post-commit updates
```

The detailed execution flow adds a durable admission barrier before Provider
effects and a Store commit before event publication. Product notices share the
Timeline but never enter the Agent reducer. These are implemented contracts;
see [Execution](RUNTIME_ARCHITECTURE.md), not a future persistence layer.

HTTP, JSON-RPC, and embedded clients may use different envelopes, but they must
not define different Session, Turn, Timeline, Tool, or Agent semantics.

## Core domain terms

| Term | Meaning |
| --- | --- |
| `Session` | Durable conversation boundary containing multiple Turns; persists `provider_kind`, with optional `bound_agent_id` derived read-only from `agents.conversation_session_id` |
| `Turn` | One logical interaction inside a Session, potentially spanning waiting and multiple invocations |
| `Timeline` | Session-addressed ordered event stream read by `timeline/` (read-only + post-commit broadcast); events identify their owning Turn |
| `AgentDefinition` | User Agent identity (`bound_agent_id`), prompts, permissions, and typed Provider config (`agents.conversation_session_id` binds its fixed primary Session) |
| `AgentHarness` | Private per-instance execution facade in `talos-harness` keyed by `ProviderInstanceKey` |
| `AgentProvider` | Process-level SPI (`AgentProviderKind`: `Kernel`, `Codex`, `Claude`, `Pi`, `Antigravity`) that creates Provider-owned in-memory `AgentSession` handles |
| `LlmProviderRouter` | Upstream LLM model transport router consumed inside Kernel and built-in model operations |
| `AgentSession` | Provider-owned in-memory handle for Turn execution and Session management; it is not durable product state |
| Agent Kernel | Built-in Kernel Agent subsystem (`talos-agent-kernel`) for one bounded Turn reasoning and tool loop |

For User, Workspace, Project, Computer ownership and binding relationships, see the
[Domain model](DOMAIN_MODEL.md). An Agent does not own the User's Workspace.
Timeline carries both Agent execution facts and independent product notices.

## Dependency direction

```text
Product binaries and user surfaces
                 |
                 v
SDK product API
                 |
                 v
Transport and Gateway adapters
                 |
                 v
Application service and orchestration
                 |
                 v
Agent Provider and focused capabilities
                 |
                 v
Infrastructure and shared types
```

Dependencies point toward stable abstractions. Lower layers do not depend on
upper product composition. Database records remain inside store boundaries;
protocol envelopes remain inside gateway boundaries; rendering state remains
inside clients.

Rust is the canonical server implementation. Language-neutral product
contracts and generated/shared domain types enable aligned SDKs without
requiring independent per-language copies of server orchestration or the domain model.

## Cross-cutting invariants

- `Session` and `Turn` are the durable lifecycle boundary for agent work.
- `Timeline` is the ordered source for user-visible execution progress.
- Agent facts and SystemNotice share one durable cursor; only Agent facts consume
  execution sequence numbers. History/replay never re-report old errors.
- One TalosError preserves private diagnostics; one ApiError crosses public
  boundaries. The handling owner reports once; rendering never uses diagnostics.
- Deployment mode gates instance configuration access in Gateway. UI visibility
  mirrors authorization; it does not enforce it. See [Deployment](../../deploy/README.md).
- Session ownership and `provider_kind` / `bound_agent_id` derivation are owned by `TalosService` (`sessions/` and `agents/`), never selected inside a tool or client.
- Multiple Agent definitions and shared Providers may be registered; host assembly in `talos-base/src/assembly/` wires them into `AgentDefinitions` through `RuntimeAgentFactory` and `&mut ProviderBinder`, keeping concrete Provider/LLM crates out of `talos-service`.
- `AgentProvider` implementations (`Kernel`, plus ACP `Codex`, `Claude`, `Pi`, and `Antigravity`) emit the same Agent events and results through their `AgentSession` contract.
- User Agent (`AgentDefinition` / `bound_agent_id`), Agent Provider (`AgentProviderKind` / `ProviderInstanceKey`), and LLM Provider (`LlmProviderRouter`) remain distinct concepts across persistence, routing, and APIs.
- Subagents create child Sessions and Turns and re-enter the normal dispatch path.
- Cognition and Action each have an explicit owner.
- Metacognition may observe and evaluate the system, but cannot bypass Service, Agent Provider, policy, or state boundaries.
- Core domain objects are strongly typed and shared across protocol projections.
- Context, tool results, file reads, and list APIs have explicit size bounds.
- State writes account for concurrency, partial failure, and crash recovery.
- Tool permission and sandbox decisions fail explicitly; no silent fallback weakens policy.

## Evolution model

Future capabilities should extend an existing boundary:

| Change | Extension boundary |
| --- | --- |
| New model provider | LLM provider implementation plus config, composition, and provider tests |
| New Agent implementation | Add typed config, an AgentProvider/AgentSession implementation, a composition-root branch, and capability tests |
| New tool or external service | Tool registry, Skill, or MCP capability |
| New execution isolation | Sandbox SPI and platform implementation |
| New client or protocol | Extend the SDK first; place protocol differences in its transport or Gateway adapter |
| New language SDK | Reuse the language-neutral product contract and prove capability parity |
| New persistence backend | Store or storage implementation behind its interface |
| New metacognition capability | Add an explicit observer/evaluator boundary; state changes re-enter existing typed Service APIs |

Create a new crate only when no existing owner can preserve cohesion. Do not add
parallel managers, registries, event buses, or protocol-specific domain models
for speculative future use.

Use Guides, Sensors, Loop, Memory, Permissions and Observability as a review lens
over these owners, not six new subsystems. `AgentHarness` remains the narrow live
lifecycle facade. Existing memory reflection is implemented; general task
evaluation, evidence-backed handoff and self-improvement remain evolution topics.

```text
Proposed improvement loop [not implemented as a generic framework]
Failure -> Evidence -> Proposed change -> Review -> Apply -> Regression
                          |                           |
                          +-- existing owners/APIs ---+
```

A future completion gate must identify criteria, evidence and artifact versions,
including not-run/failed/not-applicable outcomes. Prefer deterministic checks.
`TurnCompleted` today means execution completed, not acceptance passed. Changes
to guidance or security policy require explicit review and a defined failure path.
Memory reflection updates its own memory scopes.

## Detailed documents

- [Agent Provider architecture](RUNTIME_ARCHITECTURE.md)
- [Domain model and scope](DOMAIN_MODEL.md)
- [Memory architecture](MEMORY_ARCHITECTURE.md)
- [Client architecture](CLIENT_ARCHITECTURE.md)
- [Error handling](../development/DEVELOPMENT.md#error-handling)
- [Rust workspace modules](../reference/RUST_MODULES.md)
