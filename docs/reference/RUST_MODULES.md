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
- `crates/common/types/`: shared domain and API objects, including Skill and tool prompt contracts.
- `crates/common/agent-pb/`: generated protobuf messages and optional gRPC bindings.

- `crates/common/agent-api/`: canonical Agent messages, events and history objects.
- `crates/common/agent-protocol/` and `agent-pb/`: shared Worker ports and generated wire types.
- `crates/common/agent-client/`: authenticated protocol clients and transport primitives.
- `crates/common/run-control/`: cancellation, task cleanup and shared-home runtime Session fences.

## Agent execution

All crates under `crates/agent/*` are strictly stateless with zero `talos-store` or
`sqlx` dependencies. Durable execution persistence is inverted through the
`ExecutionEventJournal` trait, implemented by `talos-service::turn_orchestrator`.

- `crates/agent/harness/` (`talos-agent`): strictly stateless Provider SPI,
  `ExecutionEventJournal` dependency-inversion trait, `AgentEventPipeline` /
  `AgentEventSink`, and routing contracts (`AgentRouter`).
- `crates/agent/kernel/` (`talos-agent-kernel`): stateless model-driven reasoning
  and tool-loop engine.
- `crates/agent/provider-kernel/` (`talos-agent-provider-kernel`): stateless SPI-to-Kernel adaptation.
- `crates/agent/provider-acp/`, `provider-codex/`, `provider-antigravity/`,
  `provider-pi/`, `provider-claude/` (`talos-agent-provider-*`): stateless
  external and ACP Agent Provider adapters.

## Infrastructure and capabilities

- `crates/infra/`: errors, configuration, logging, storage, authentication, automation, runtime settings, and system metadata.
- `crates/infra/system-info/`: bounded Linux/macOS hardware collection (`collect()` using `sysinfo` and `wgpu`). Identity, authorization, and heartbeat remain with their existing owners.
- `crates/perception/channels/`: external channel adapters.
- `crates/cognition/memory/`: typed memory documents (`MemoryRecord`, `MemoryKind`) and reader/writer ports; `talos-service::turn_orchestrator` drives Dream formation and `talos-store` owns the derived SQLite FTS5 index.
- `crates/action/`: tools, Skills, plugins, MCP, permission policy, sandbox execution, and browser host backends (`crates/action/browser/`, with no gateway dependency).

## Orchestration, connections, and gateways

- `crates/orchestration/store/` (`talos-store`): the **sole** single-node
  persistence crate. Owns the unified SQLite schema (`conf/migrations/sqlite/0001_init.sql`),
  read-only legacy database rejection, Turn JSONL logs (`TurnLog`) under
  `TALOS_HOME/data/history/`, local `turn_usage` accounting, derived `memory`
  FTS5 search index, `files` catalog, `timeline` event positions (seeded at
  `1 << 50`), Computer registrations, per-Computer Agent name claims, and
  execution recovery state.
- `crates/orchestration/service/` (`talos-service`): authorizes requests, routes
  to the owning Computer, merges scoped pages, and hosts
  `talos-service::turn_orchestrator`, which owns Turn admission, event
  persistence via `ExecutionEventJournal`, checkpoints, settlement, Dream
  formation, and crash recovery.
- `crates/orchestration/control-plane/` (`talos-control-plane`): account-authorized
  node registration, leases, directory publication, and shared admission protection.
- `crates/connections/talos-connections/` (`talos-connections`): dedicated
  connection plane (`ConnectionsServer`, `ConnectionsDirectory`, `ConnectionsStore`)
  with **zero business tables** (`conf/migrations/connections/0001_init.sql`).
  Owns Computer directory, lease authority, Preview subdomain routing
  (`PreviewSubdomainRoute`), in-memory OAuth state-hash callback routing
  (`OAuthCallbackRouter`), and Remote Desktop WebSocket ticket routing
  (`DesktopTicketRouter`) over Relay Media Stream.
- `crates/gateway/relay-server/` (`talos-relay-server`): independent Talos Relay
  Server decoupled via the `RelayAuthority` trait, providing bounded HTTP/SSE
  forwarding and bidirectional `RelayLane::Media` streams over outbound WSS,
  with zero dependency on `talos-control-plane`, `agent-pb`, or `talos-store`.
- `crates/orchestration/router/` and `coordinator/`: Agent binding and dispatch.
- `crates/gateway/`: shared Gateway API (`core`), HTTP (`http`), JSON-RPC
  `app-server`, and protocol definitions (`app-protocol`).
- `crates/gateway/sdk/`: Rust client (`talos-sdk`) for Gateway and App Server.

## Composition and entry points

- `crates/app/talos-base/`: shared runtime composition for product binaries and
  embedded clients. `server` gates channel orchestration and cloud
  authority/listeners; `relay` adds the Server relay, while `relay-client`
  composes personal outbound publishing. Personal entry points do not depend on
  Server implementation libraries.
- `crates/app/talos-files/` (`talos-files`, renamed from `talos-worker-files`):
  single-node file catalog, validation, and object storage (`FileService`),
  retaining both local filesystem (`data/uploads/`) and S3 backends via OpenDAL.
- `crates/app/talos-worker/`: shared RPC and library entry points. `src/agent/`
  handles Session lifecycle, input queues, subagents, and automation.
  `src/manager/` handles definitions, workspace, and catalog access. Metrics
  reports local observations.
- `crates/app/talos-upgrade/`: release upgrade capability.
- `apps/sdk-embedded/`: in-process Rust SDK (`talos-sdk-embedded`).
- `apps/tui/`: the `talos` terminal product (`talos-tui`).
- `bin/app-server/`: local JSON-RPC adapter binary (`app-server`).
- `bin/talos-connections/`: standalone connection-plane binary (`talos-connections`).
- `bin/talos-server/`: HTTP and Web UI server binary (`talos-server`).

When membership changes, update this inventory from `Cargo.toml`. Historical
translations must link to the current inventory rather than claim a stale count.
