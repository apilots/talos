# Rust workspace modules

[Chinese](RUST_MODULES_zh.md)

[Cargo workspace](../../talos-rs/Cargo.toml)

## Common

- `crates/common/llm/`: provider contract plus Anthropic, Bailian, DeepSeek,
  Ollama, OpenAI, and OpenRouter implementations.
- `crates/common/guard-task/`: supervised periodic tasks with shared lifecycle, cancellation, safe joins and uniform logs; business work stays in its owning layer.
- `crates/common/fs/`: bounded and safe filesystem operations.
- `crates/common/file-preview/`: bounded file preview generation.
- `crates/common/knowledge-format/`: shared structured knowledge document format.
- `crates/common/prompt/`: prompt and dynamic context construction.
- `crates/common/types/`: shared domain and API objects (`ProviderInstanceKey`-aware bindings, Skill and tool prompt contracts).
- `crates/common/agent-api/`: canonical Agent messages, events and history objects.
- `crates/common/agent-protocol/`: shared execution and wire contract types.
- `crates/common/run-control/`: cancellation, task cleanup and shared-home runtime Session fences.

## Agent execution

All crates under `crates/agent/*` are strictly stateless with zero `talos-store` or
`sqlx` dependencies. Durable execution persistence is inverted through the
`ExecutionEventJournal` trait, implemented privately inside `talos-service::turns::invocation`.

- `crates/agent/harness/` (`talos-agent`): strictly stateless `AgentProvider` SPI,
  `ProviderInstanceKey`, `ExecutionEventJournal` dependency-inversion trait, and
  `AgentEventPipeline` / `AgentEventSink`.
- `crates/agent/kernel/` (`talos-agent-kernel`): stateless model-driven reasoning
  and tool-loop engine.
- `crates/agent/provider-kernel/` (`talos-agent-provider-kernel`): stateless SPI-to-Kernel adaptation.
- `crates/agent/provider-acp/`, `provider-codex/`, `provider-antigravity/`,
  `provider-pi/`, `provider-claude/` (`talos-agent-provider-*`): stateless
  external and ACP Agent Provider adapters.

## Infrastructure and capabilities

- `crates/infra/`: errors (`error`), configuration (`config`), logging (`logging`), storage (`storage`), authentication (`auth`), automation (`automation`), and system metadata (`system-info`).
- `crates/infra/system-info/`: bounded Linux/macOS hardware collection (`collect()` using `sysinfo` and `wgpu`). Identity, authorization, and heartbeat remain with their existing owners.
- `crates/cognition/memory/`: typed memory documents (`MemoryRecord`, `MemoryKind`, `MemoryProducer`) and reader/writer ports; `talos-service::sessions::dream` selects eligible Sessions and acknowledges consumption, `turns::dream` coordinates formation and receipts, `turns::invocation::dream` runs bounded Provider formation when `AgentCapabilities::dream_memory` is true, and `talos-store` owns the derived SQLite FTS5 index.
- `crates/action/`: tools, Skills, plugins, MCP, permission policy, sandbox execution, and browser host backends (`crates/action/browser/`, with no gateway dependency).

## Orchestration, connections, and gateways

- `crates/orchestration/store/` (`talos-store`): the **sole** single-node
  persistence crate. Owns the unified SQLite schema (`conf/migrations/sqlite/0001_init.sql`),
  read-only legacy database rejection (`inspect_embedded_schema_read_only`), Turn JSONL logs (`TurnLog`) under
  `TALOS_HOME/data/history/`, local `turn_usage` accounting, derived `memory`
  FTS5 search index, `files` catalog, `timeline` event positions (seeded at
  `1 << 50`), local Computer ownership cache (`agent_nodes`), single-direction
  `Agent -> Session` claims (`agents.conversation_session_id`), unified `projects`
  and `sessions` (`sessions` persists **only** immutable `provider_kind`; optional
  `bound_agent_id` is derived read-only by joining `agents.conversation_session_id = COALESCE(tree_root_session_id, session_key)`),
  and execution recovery state. (Authoritative Computer registrations belong to `talos-connections`.)
- `crates/orchestration/service/` (`talos-service`): authorizes requests and owns
  single-node business orchestration with zero direct dependencies on concrete
  `talos-agent-provider-*` or `talos-llm-*` provider crates, across `lib.rs`,
  `service.rs` (`TalosService`), named root domain modules (`access/`, `account/`,
  `computer/`, `config/`, `desktop/`, `file/`, `model/`, `profile/`, `project/`),
  feature-gated `test_support/`, and seven core domains:
  1. `agents/` (user-defined Agents, catalog, definitions, `RetiredHarnesses` single shutdown owner, `RuntimeAgentFactory` trait and concrete `ProviderBinder`),
  2. `sessions/` (CRUD, settings, history, title retention `title.rs`, Dream maintenance `dream.rs`, `send.rs`, `fork.rs`, child tree, deletion),
  3. `turns/` (single Turn orchestration path: typed `ExecutionCapabilities` / `ExecutionMode` (`Bare | Management | ManagementJournal | Live`), `ExecutionAttachment`, admission, `session_gate.rs` + `session_gate/marker.rs`, delivery, recovery, `dream.rs`, `reflection.rs`, `queue/`, `subagent/`, `tools/`, and private `invocation/` implementing `AgentHarness` and `ExecutionEventJournal`),
  4. `timeline/` (strictly read-only Store queries, cursor, subscription, post-commit replay/broadcast, snapshot),
  5. `automation/` (goals, jobs, scheduler, actions, dispatch),
  6. `workspace/` (`fs/`, `worktree/`, `memory/`, `skills/`, `docs/`),
  7. `plugins/` (catalog, configuration, credentials, MCP, OAuth).
- `crates/connections/talos-connections/` (`talos-connections`): dedicated
  connection plane (`ConnectionsServer`, `ConnectionsDirectory`, `ConnectionsStore`)
  with **zero business tables** (`conf/migrations/connections/0001_init.sql`),
  configured via `connections.base_url` on `RELAY_VERSION = 1`.
  `connectionsEndpoint` is a Desktop response field, not a YAML configuration key.
  Owns Computer directory, lease authority, Preview subdomain routing
  (`PreviewSubdomainRoute`), in-memory OAuth state-hash callback routing
  (`OAuthCallbackRouter`), and Remote Desktop WebSocket ticket routing
  (`DesktopTicketRouter`) over Relay Media Stream.
- `crates/gateway/relay-server/` (`talos-relay-server`): independent Talos Relay
  Server decoupled via the `RelayAuthority` trait, speaking `RELAY_VERSION = 1`
  for bounded HTTP/SSE forwarding and bidirectional `RelayLane::Media` streams over
  outbound WSS, with zero dependency on `talos-connections` or `talos-store`.
- `crates/gateway/`: concrete `Gateway` (`core`), HTTP (`http`), JSON-RPC
  `app-server`, and protocol definitions (`app-protocol`). With `relay-client`,
  `http/src/relay/` adapts relayed requests, responses and media. Host
  `relay_host.rs` manages the outbound connection and lease lifecycle.
- `crates/gateway/sdk/`: Rust client (`talos-sdk`) for Gateway and App Server.

## Composition and entry points

- `crates/app/talos-base/`: shared runtime composition (`src/assembly/` hosting
  `ExecutionRuntime`, `ExecutionStartup`, `ExecutionManagement`, `ExecutionHost`,
  `DefinitionFactory` implementing `RuntimeAgentFactory`, `hooks.rs` installing Browser,
  Worktree and Kernel memory hooks, and `acp*` provider/binding
  wiring) plus `application_runtime.rs` / `application_automation.rs` (`shutdown_runtime_sequence`
  and separate host-maintenance vs Session-automation switches). `server` gates
  HTTP server assembly, while `relay-client` composes
  personal outbound publishing over `connections.base_url`
  (`RELAY_VERSION = 1`). Personal entry points do not depend on Server implementation
  libraries.
- `crates/app/talos-files/` (`talos-files`): single-node file catalog, validation,
  and object storage (`FileService`), retaining both local filesystem
  (`data/uploads/`) and S3 backends via OpenDAL.
- `crates/app/talos-upgrade/`: release upgrade capability.
- `apps/sdk-embedded/`: in-process Rust SDK (`talos-sdk-embedded`).
- `apps/app-server-test-client/`: JSON-RPC App Server test client (`talos-app-server-test-client`).
- `apps/tui/`: the `talos` terminal product (`talos-tui`).
- `bin/app-server/`: local JSON-RPC adapter binary (`app-server`).
- `bin/talos-connections/`: standalone connection-plane binary (`talos-connections`).
- `bin/talos-server/`: HTTP and Web UI server binary (`talos-server`).

When membership changes, update this inventory from `Cargo.toml`. Historical
translations must link to the current inventory rather than claim a stale count.
