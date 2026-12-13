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
- `crates/agent/store/`: Worker execution journal, recovery and private Memory index.

## Infrastructure and capabilities

- `crates/infra/`: errors, configuration, logging, storage, authentication, automation, and system metadata.
- `crates/infra/system-info/`: bounded Linux/macOS hardware collection for Worker registration; exposes `collect()` using sysinfo and wgpu. Identity, authorization, and heartbeat remain with their existing owners.
- `crates/perception/channels/`: external channel adapters.
- `crates/cognition/memory/`: typed memory documents and reader/writer ports;
  Service owns product policy and Store owns Dream Memory persistence/indexing.
- `crates/action/`: tools, Skills, plugins, MCP, permission policy, and sandbox execution.

## Orchestration and gateways

- `crates/orchestration/store/`: management/product Store interfaces and durable Worker fact projections.
- `crates/orchestration/service/`: product-facing application service facade and cursor-based materialization of Worker facts.
- `crates/orchestration/control-plane/`: account-authorized node registration, leases, directory publication, shared admission protection and managed Worker lifecycle.
- `crates/gateway/relay-server/`: optional, bounded personal-product HTTP transport over outbound WSS. Cloud products enter their Server services directly; the Relay retains no product database.
- `crates/orchestration/router/` and `coordinator/`: Agent binding and dispatch.
- `crates/gateway/`: shared Gateway API, HTTP, JSON-RPC app-server, and protocol definitions.
- `crates/gateway/sdk/`: Rust client for Gateway and App Server.

## Composition and entry points

- `crates/app/talos-base/`: shared runtime composition for product binaries and embedded clients. `server` gates channel orchestration and cloud authority/listeners; `relay` adds the Server relay, while `relay-client` composes personal outbound publishing. Personal entry points do not depend on Server implementation libraries.
- `crates/app/talos-worker/`: Worker Agent/Manager/Metrics APIs, instance composition and shared RPC/Lib ingress for embedded and standalone hosts.
- `crates/app/talos-upgrade/`: release upgrade capability.
- `apps/sdk-embedded/`: in-process Rust SDK.
- `apps/tui/`: the `talos` terminal product.
- `bin/app-server/`: local JSON-RPC adapter binary.
- `bin/talos-server/`: HTTP and Web UI server binary.
- `bin/talos-worker/`: standalone Agent worker binary.

When membership changes, update this inventory from `Cargo.toml`. Historical
translations must link to the current inventory rather than claim a stale count.

- `crates/action/browser/`: Worker browser state, private invocation/input fences and concrete Docker/native backends. The injected native host port has no gateway dependency; app-server owns JSONL correlation and media consumption.
