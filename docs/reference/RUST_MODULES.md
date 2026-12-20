# Rust workspace modules

[Chinese](RUST_MODULES_zh.md)

[Cargo workspace](../../talos-rs/Cargo.toml)

## Common

- `crates/common/llm/`: provider contract plus Anthropic, Bailian, DeepSeek,
  Ollama, OpenAI, and OpenRouter implementations.
- `crates/common/guard-task/`: supervised periodic tasks with shared lifecycle, cancellation, safe joins and uniform logs; business work stays in its owning layer.
- `crates/common/fs/`: bounded and safe filesystem operations.
- `crates/common/knowledge-format/`: shared structured knowledge document format.
- `crates/common/prompt/`: prompt and dynamic context construction.
- `crates/common/types/`: shared domain and API objects, including Skill and tool prompt contracts.
- `crates/common/agent-pb/`: generated protobuf messages and optional gRPC bindings.

- `crates/common/agent-api/`: canonical Agent messages, events and history objects.
- `crates/common/agent-protocol/` and `agent-pb/`: shared Worker ports and generated wire types.
- `crates/common/agent-client/`: authenticated protocol clients and transport primitives.
- `crates/common/run-control/`: cancellation, task cleanup and shared-home runtime Session fences.

## Agent execution

- `crates/agent/harness/`: Provider SPI, Harness lifecycle and event consistency.
- `crates/agent/kernel/`: private model-driven execution engine.
- `crates/agent/provider-kernel/`: SPI-to-Kernel adaptation.
- `crates/agent/store/`: Worker persistence and recovery. Under `src/execution/`,
  `catalog/` owns Project, Agent and Session details and scoped paging,
  `timeline/` owns event positions, notices and active Turn reads, and
  `tree.rs`, `dream.rs` and `automation` own child Sessions, Dream progress
  and automation state. The execution journal and private Memory index stay local.

## Infrastructure and capabilities

- `crates/infra/`: errors, configuration, logging, storage, authentication, automation, and system metadata.
- `crates/infra/system-info/`: bounded Linux/macOS hardware collection for Worker registration; exposes `collect()` using sysinfo and wgpu. Identity, authorization, and heartbeat remain with their existing owners.
- `crates/perception/channels/`: external channel adapters.
- `crates/cognition/memory/`: typed memory documents and reader/writer ports;
  Worker owns Dream formation and progress. Host maintenance schedules work and settles usage.
- `crates/action/`: tools, Skills, plugins, MCP, permission policy, and sandbox execution.

## Orchestration and gateways

- `crates/orchestration/store/`: Server accounts, Computer registration and heartbeat data,
  routing, resource bindings, Agent name claims and usage accounting.
- `crates/orchestration/service/`: authorizes requests, routes to the owning Computer
  and merges scoped pages. Session lists and timeline delivery read through the Worker API.
- `crates/orchestration/control-plane/`: account-authorized node registration, leases, directory publication, shared admission protection and managed Worker lifecycle.
- `crates/gateway/relay-server/`: independent Talos Relay Server for bounded HTTP forwarding over outbound WSS. It has no feature-specific logic or product database.
- `crates/orchestration/router/` and `coordinator/`: Agent binding and dispatch.
- `crates/gateway/`: shared Gateway API, HTTP, JSON-RPC app-server, and protocol definitions.
- `crates/gateway/sdk/`: Rust client for Gateway and App Server.

### Upgrade-only transfer

`orchestration/store/src/handoff.rs` stages pre-`202612200017` bindings for
`agent/store/src/execution/handoff.rs`. Only the bound Computer imports them.
The last acknowledged import removes the staging table and guards. Normal reads
never consult pending payloads. Retire the export, import RPC and receipt code
together once supported upgrades all start at or after that schema and no
installation can resume an unfinished transfer.

## Composition and entry points

- `crates/app/talos-base/`: shared runtime composition for product binaries and embedded clients. `server` gates channel orchestration and cloud authority/listeners; `relay` adds the Server relay, while `relay-client` composes personal outbound publishing. Personal entry points do not depend on Server implementation libraries.
- `crates/app/talos-worker/`: shared RPC and library entry points. `src/agent/` handles
  Session lifecycle, input queues, subagents and automation. `src/manager/`
  handles definitions, workspace and catalog access. Metrics reports local observations.
- `crates/app/talos-upgrade/`: release upgrade capability.
- `apps/sdk-embedded/`: in-process Rust SDK.
- `apps/tui/`: the `talos` terminal product.
- `bin/app-server/`: local JSON-RPC adapter binary.
- `bin/talos-server/`: HTTP and Web UI server binary.
- `bin/talos-worker/`: standalone Agent worker binary.

When membership changes, update this inventory from `Cargo.toml`. Historical
translations must link to the current inventory rather than claim a stale count.

- `crates/action/browser/`: Worker browser state, private invocation/input fences and concrete Docker/native backends. The injected native host port has no gateway dependency; app-server owns JSONL correlation and media consumption.
