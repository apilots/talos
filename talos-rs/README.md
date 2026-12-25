# Talos Rust workspace

[Chinese](README_zh.md)

`talos-rs` contains the Talos runtime, application service, concrete gateway,
Rust SDKs, terminal product, connection plane, and server binaries. It is the
owner of shared product semantics used by Web, Desktop, TUI, HTTP, and embedded
clients.

## Layout

```text
talos-rs/
|-- crates/
|   |-- common/          Shared types, LLM providers, prompts, and filesystem
|   |-- infra/           Error, config, logging, storage, auth, and automation
|   |-- perception/      External channel adapters
|   |-- cognition/       Memory capabilities
|   |-- action/          Tools, Skills, MCP, policy, and sandboxing
|   |-- orchestration/   Store (`talos-store`) and seven-domain service (`talos-service`)
|   |-- connections/     Computer connection plane (`talos-connections`)
|   |-- gateway/         Concrete `ServiceGateway` (`core`), HTTP, app-server, relay, SDK, protocol
|   `-- app/             Runtime composition (`talos-base`), files, and upgrade capability
|-- apps/                Rust SDKs, TUI, and app-server test client
`-- bin/                 `app-server`, `talos-connections`, and `talos-server` binaries
```

See [Rust workspace modules](../docs/reference/RUST_MODULES.md) for the current
inventory and [System architecture](../docs/architecture/ARCHITECTURE.md)
for cross-component boundaries.

## Entry points

| Binary | Package | Purpose |
| --- | --- | --- |
| `talos` | `talos-tui` | TUI and command mode using the embedded runtime |
| `app-server` | `app-server` | Local JSON-RPC over stdio adapter for Desktop and protocol tests |
| `talos-connections` | `talos-connections` | Connection-plane directory, lease authority, and `RELAY_VERSION = 1` forwarding |
| `talos-server` | `talos-server` | HTTP API, SSE, and Web UI server |

## Run

From the repository root:

```bash
just dev-server
cargo run --manifest-path talos-rs/Cargo.toml -p talos-tui --bin talos
cargo run --manifest-path talos-rs/Cargo.toml -p talos-tui --bin talos -- exec "hello"
```

`app-server` is a protocol adapter, not the deployable product server. The TUI
uses `talos-sdk-embedded` and does not start an app-server child process.

## Validate

```bash
just fmt
cargo check --manifest-path talos-rs/Cargo.toml --locked --bins --lib
just test -p talos-service
just clippy
```

Prefer the smallest package or test filter that proves the change. Protocol
shape changes also require `just gen-app-protocol`.

## Boundary rules

- Gateways enter through concrete `ServiceGateway`; `TalosService` owns single-node product lifecycle semantics across its seven core domains (`agents/`, `sessions/`, `turns/`, `timeline/`, `automation/`, `workspace/`, `plugins/`) plus root domain modules.
- Store records (`talos-store`) do not cross service, protocol, SDK, or UI boundaries.
- Ownership is single-direction: `Session -> Provider` (via immutable `provider_kind` and `ProviderInstanceKey`) and `Agent -> Session` (via `agents.conversation_session_id`). Agent identity (`AgentDefinition`), Agent Provider (`AgentProviderKind`), and LLM Provider (`LlmProvider`) remain distinct concepts.
- Local Turn orchestration flows along the single `turns/` path, with `turns/session_gate.rs` gating local admission and private `turns/invocation/` owning `AgentHarness` lifecycle and `ExecutionEventJournal`.
- Host assembly lives in `talos-base/src/assembly/` (`RuntimeAgentFactory` + `&mut ProviderBinder`), wiring `Kernel` and ACP Providers (`Codex`, `Claude`, `Pi`, `Antigravity`) through the `AgentProvider` SPI without adding concrete Provider/LLM dependencies to `talos-service` or changing `TalosService` / `ServiceGateway` semantics.
- Rust `AppServerClient` and `EmbeddedServerClient` implement the same `GatewayClient` capability contract; remote Computer connectivity configures `connectionsEndpoint` / `connections_endpoint` over `RELAY_VERSION = 1`.
- Tools, Skills, MCP, permissions, and sandbox failures remain explicit.
- Admission precedes Provider effects; Store commit precedes Timeline publication.
- Agent facts and product notices share a cursor, but only Agent facts enter execution reducers.

## Related documentation

- [Runtime architecture](../docs/architecture/RUNTIME_ARCHITECTURE.md)
- [Domain model](../docs/architecture/DOMAIN_MODEL.md)
- [Memory architecture](../docs/architecture/MEMORY_ARCHITECTURE.md)
- [Error handling](../docs/development/DEVELOPMENT.md#error-handling)
- [Development workflow](../docs/development/DEVELOPMENT.md)
- [TUI notes](apps/tui/README.md)
- [App Server protocol](crates/gateway/app-protocol/README.md)
