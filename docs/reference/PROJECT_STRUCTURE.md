# Project structure

[Chinese](PROJECT_STRUCTURE_zh.md)

This document describes the current top-level repository layout. Detailed crate
inventory lives in [Rust workspace modules](RUST_MODULES.md).

## Repository layout

| Directory | Owns |
| --- | --- |
| [talos-rs](../../talos-rs/README.md) | Runtime, gateways, SDKs and binaries |
| [talos-app](../../talos-app/README.md) | Web, Desktop and TypeScript SDK |
| [talos-e2e](../../talos-e2e/README.md) | Cross-component acceptance |
| [talos-bench](../../talos-bench/README.md) | Agent benchmark runners |
| [deploy](../../deploy/README.md) | Deployment and installation |
| [conf](../../conf/) | Managed configuration and migrations |
| [spec](../../spec/README.md) | Active and archived change designs |
| [build](../../build/) and [scripts](../../scripts/) | Packaging and repository automation |

## Sources of truth

| Fact | Source |
| --- | --- |
| Rust workspace membership | `talos-rs/Cargo.toml` |
| JavaScript workspace membership | `talos-app/pnpm-workspace.yaml` |
| Common development commands | Root `justfile` |
| Active and archived change designs | `spec/REGISTRY.md` |
| E2E scenario discovery | `talos-e2e/run_e2e.sh` and `talos-e2e/scenarios/` |
| Deployment topology | `deploy/` assets and README |
| Computer environment authorization | Verified Computer owner, Service admission and Computer credentials |
| Public errors and product notices | [Error handling](../development/DEVELOPMENT.md#error-handling) and generated protocol types |

Local `IMPLEMENTATION_PLAN.md` files are ignored working notes, not durable
repository evidence. Current domain and memory references live under architecture;
historical decisions and delivery references remain in Spec/PR records.

Generated outputs such as `target/`, `dist/`, reports, logs, and test results are
not part of the maintained source layout.
