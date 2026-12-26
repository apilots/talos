# Domain model and scope

This document owns the vocabulary shared by the [system](ARCHITECTURE.md),
[execution](RUNTIME_ARCHITECTURE.md) and [memory](MEMORY_ARCHITECTURE.md) views.
Names below describe existing boundaries, not proposed new services.

## Identity and ownership

```text
Trusted User + configured WorkspaceDefinition
                       |
                       v
       EffectiveWorkspace {workspace_id, user_id, root}
                       |
                       | scope for shared files and memory
                       v
          +-------------------------+      agents.conversation_session_id
          | Product Session         |<------------------------------------+
          | durable ID/config/title |                                     |
          +------------+------------+                             +-------+--------+
                       |                                          | Agent Identity |
             Session -> Provider                                  | AgentDefinition|
            (provider_kind +                                      | bound_agent_id |
             ProviderInstanceKey)                                 +-------+--------+
                       |                                                  |
                       v                                                  |
         turns/ + private invocation/                                     |
          +------------+------------+                                     |
          | AgentContext for Turn   |<-- LLM Provider (ModelSelection)    |
          | + optional Project/cwd  |                                     |
          +------------+------------+                                     |
                       |                                                  |
                       v                                                  |
              Provider-owned AgentSession <-------------------------------+
              live handle + private resumable artifacts
```

Arrows indicate resolution or use, not filesystem nesting. Ownership is strictly
single-direction:

- `Session -> Provider`: Every Session persists **only** its immutable
  `provider_kind` (`AgentProviderKind`). Optional `bound_agent_id` is **not**
  persisted on `sessions`; it is derived read-only by joining
  `agents.conversation_session_id = COALESCE(sessions.tree_root_session_id, sessions.session_key)`.
  Turn dispatch resolves the execution instance through `ProviderInstanceKey`
  (`Shared(AgentProviderKind)` or `Agent(agent_id)`).
- `Agent -> Session`: A configured Agent binds its primary conversation Session
  one-way via `agents.conversation_session_id`. An Agent does not own a User's
  Workspace; multiple Sessions using different Agents can share memory when their
  trusted User and Workspace identities match.
- Three distinct concepts remain separate across persistence, routing, and APIs:
  1. **Agent identity** (`AgentDefinition` / `bound_agent_id`): configured
     persona, prompts, permissions, and presentation claim.
  2. **Agent Provider** (`AgentProviderKind` + `ProviderInstanceKey`, e.g.
     Kernel or ACP providers): the execution runtime implementing `AgentProvider`
     and owning live `AgentSession` handles.
  3. **LLM Provider** (`LlmProviderRouter` resolved from `ModelSelection`): the
     upstream model transport used inside an Agent Provider such as Kernel.
- **Memory provenance** (`generated.by`): Workspace and Dream memory are scoped
  by `User + Workspace`, independent of User Agent identity. `OkfGenerated.by`
  records `MemoryProducer` as `user:<user_id>` for user edits and
  `provider/<provider_kind>` (e.g., `provider/kernel`) for Provider-generated
  memory.

| Object | Owner and meaning | Not equivalent to |
| --- | --- | --- |
| User | Authentication supplies the trusted identity | A client-provided directory segment |
| WorkspaceDefinition | Config owns logical ID and root prefix | Agent configuration or a Project |
| EffectiveWorkspace | Config resolves Workspace and User to an authorized root | Arbitrary client-supplied path |
| Project | Product-owned work target and directory association | The shared memory scope |
| Product Session | Service/Store own durable binding, configuration and lifecycle | Provider handle or prompt transcript |
| Agent Identity | Configured Agent definition (`AgentDefinition` / `bound_agent_id`) and one-way `agents.conversation_session_id` | Agent Provider or LLM Provider |
| Agent Provider | Execution backend (`AgentProviderKind`: `Kernel`, `Codex`, `Claude`, `Pi`, `Antigravity`; indexed by `ProviderInstanceKey`) | Agent identity or LLM Provider |
| LLM Provider | Model API adapter (`LlmProviderRouter`) selected by `ModelSelection` | Agent identity or Agent Provider |
| AgentSession | Provider-owned live execution/management handle | A second persisted Session record |
| Turn | One logical interaction identified by `AgentTurnRef` | Exactly one model call or invocation |
| AgentContext | Service-authorized inputs resolved on the Computer for one Turn | A serialized duplicate of Session state |

## Workspace and working directory

```text
TALOS_HOME + WorkspaceDefinition.root_prefix + trusted user_id
                                |
                                v
                     EffectiveWorkspace.root
                     |-- MEMORY.md
                     `-- <memory_dirname>/...

Session + optional Project + current-directory/environment inputs
                                |
                                v
                     AgentContext.working_directory
```

Relative root prefixes resolve under Talos Home; configured absolute prefixes
remain absolute. Config validates IDs and overlapping prefixes. The default
definition is `default` with prefix `workspace-talos`. Other paths must be derived
through the existing configuration owner, not reconstructed from Agent names.
Working-directory resolution is a separate Service decision; changing the work
target does not itself create a new memory scope.

## Binding, admission, and transports

- Resolve the initial `ProviderInstanceKey` (`Shared(provider_kind)` or
  `Agent(agent_id)`) at Session creation; dispatch later work with the Session's
  exact binding. Do not silently re-route each Turn.
- All product gateways (HTTP, App Server, embedded SDK) enter through concrete
  `Gateway` into `TalosService`. Single-node Turn orchestration lives under
  `turns/`, with `turns/session_gate.rs` as the sole local admission boundary and
  private `turns/invocation/` owning Provider harness composition.
- Service supplies the saved Agent, Session, Workspace and user IDs in
  [AgentSessionContext](../../talos-rs/crates/common/agent-protocol/src/context.rs).
  It adds the Turn, model selection, permissions, Project and directory inputs.
  The [Turn execution context](../../talos-rs/crates/orchestration/service/src/turns/context.rs)
  and [private invocation context](../../talos-rs/crates/orchestration/service/src/turns/invocation/context.rs)
  resolve the effective Workspace and model before admission. Journal reads use
  the saved identity even after an Agent is retired.
- A logical Turn can release its live invocation while waiting for input and
  continue under the same identity. A terminal Turn is distinct from a waiting one.
- Provider `clear_session` / `AgentSession::clear` deletes reconstructable
  Provider-owned state while keeping the handle usable (Kernel clear deletes
  private Session artifacts). A client can call `session/close` to release live
  Provider resources for one authorized idle Session. Service checks ownership,
  reserves the Session gate and validates the history cursor. Close preserves
  history and native bindings for resume. Other Sessions continue running.
  Deletion retires the Session after confirmed cleanup. Shutdown drains the host.
- Connection-plane connectivity configures `connections.base_url`;
  `connectionsEndpoint` is a Desktop response field, not a YAML configuration key.
  Connectivity uses the single `RELAY_VERSION = 1` relay protocol for Computer
  registration, lease authority, and HTTP/SSE/Media forwarding.

## Source ownership

- [Workspace resolution](../../talos-rs/crates/infra/config/src/workspace.rs)
- [Session context construction](../../talos-rs/crates/orchestration/service/src/sessions/service.rs)
- [Execution context types](../../talos-rs/crates/common/agent-protocol/src/context.rs)
- [Provider lifecycle contract](../../talos-rs/crates/agent/harness/src/provider.rs)
