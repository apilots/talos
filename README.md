# Talos

**Open-source AI agent runtime in Rust.** Durable, replayable sessions, multiple LLM providers, memory, Skills, MCP, sandboxing, and local + remote computers. One runtime for TUI, web, desktop and SDK.

[![License](https://img.shields.io/github/license/apilots/talos)](LICENSE)
[![Release](https://img.shields.io/github/v/release/apilots/talos)](https://github.com/apilots/talos/releases)
[![Stars](https://img.shields.io/github/stars/apilots/talos?style=social)](https://github.com/apilots/talos/stargazers)
[![X](https://img.shields.io/badge/X-@__talosai-black?logo=x)](https://x.com/_talosai)

[Website](https://talos.love) · [Download](https://github.com/apilots/talos/releases) · [Chinese](README_zh.md)

## Product entry points

| Entry point | Kind | Purpose |
| --- | --- | --- |
| `talos` | Product | TUI and non-interactive terminal commands using the embedded runtime |
| `talos-server` | Product | HTTP API, SSE timeline streaming, and hosted Web UI server |
| Web UI | Product surface | React UI served in development or by `talos-server` |
| Desktop | Product | Electron shell backed by the local app-server |
| `app-server` | Internal adapter | JSON-RPC over stdio for Desktop and protocol tests |

## Core capabilities

- Session, turn, project, and timeline lifecycle management
- Model-neutral agent execution with multiple LLM providers
- Persistent memory and bounded context construction
- Durable execution events and independent product notices with replayable history
- Structured errors shared by requests, streams, history, and client presenters
- Built-in tools, Skills, MCP server plugins, policy, and sandbox execution
- Parent-child subagent collaboration through the same runtime dispatch path
- SDK-first access and shared domain semantics across Web, Desktop, TUI, and gateways
- Capability parity as the required contract for TypeScript, Rust, and embedded SDK evolution

## Architecture and repository

The Rust runtime owns Session and Turn lifecycle, model execution and tool
policy. Clients share the SDK contract and replay a durable Timeline. Computer
ownership authorizes execution and environment changes. See
[system architecture](docs/architecture/ARCHITECTURE.md) and the
[repository map](docs/reference/PROJECT_STRUCTURE.md).

## Install

Run the installer and choose TUI, Server, or Connections.

```bash
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh
```

Use `sh -s -- --tui`, `sh -s -- --server`, or `sh -s -- --connections` after the pipe to skip the menu.
For a new Computer, sign in to Talos Desktop or redeem a one-time code from **Connect a computer** using the command generated there.
Linux AMD64/ARM64 and Apple silicon Macs are supported. See the [installation guide](deploy/install/README.md).

## Quick start

Use Rust, Cargo, Python 3.11+, Node.js 24 and the pnpm version pinned
in [package.json](talos-app/package.json). Bootstrap the repository tools and
frontend dependencies.

```bash
cargo install --locked just
just install-tools
just setup-git-hooks
pnpm --dir talos-app install
```

For the bundled DeepSeek route, set `TALOS_LLM_DEEPSEEK_API_KEY` in the server
environment. Start the server and Web UI in separate terminals.

```bash
export TALOS_LLM_DEEPSEEK_API_KEY="your-api-key"
just dev-server
```

```bash
just dev-web
```

Run the terminal client:

```bash
cargo run --manifest-path talos-rs/Cargo.toml -p talos-tui --bin talos
```

Run scoped checks from the [development guide](docs/development/DEVELOPMENT.md).

## Documentation

- [Documentation index](docs/README.md)
- [Deployment](deploy/README.md) and [release workflow](docs/development/RELEASE.md)
- [Contributing](CONTRIBUTING.md) and [change specifications](spec/REGISTRY.md)

## License

Talos original code is licensed under the [MIT License](LICENSE). Talos
attributions are in [NOTICE](NOTICE), and dependency notices are in
[THIRD_PARTY_NOTICES](THIRD_PARTY_NOTICES).
