# Project structure

[Chinese](PROJECT_STRUCTURE_zh.md)

This document describes the current top-level repository layout. Detailed crate
inventory lives in [Rust workspace modules](RUST_MODULES.md).

## Sources of truth

| Fact | Source |
| --- | --- |
| Rust workspace membership | `talos-rs/Cargo.toml` |
| JavaScript workspace membership | `talos-app/pnpm-workspace.yaml` |
| Common development commands | Root `justfile` |
| Active and archived change designs | `spec/REGISTRY.md` |
| E2E scenario discovery | `talos-e2e/run_e2e.sh` and `talos-e2e/scenarios/` |
| Deployment topology | `deploy/` assets and README |
| Computer environment authorization | Verified Computer owner, Service admission and Worker credentials |
| Public errors and product notices | `docs/architecture/ERROR_MODEL.md` and generated protocol types |

Local `IMPLEMENTATION_PLAN.md` files are ignored working notes, not durable
repository evidence. Current domain and memory references live under architecture;
historical decisions and delivery references remain in Spec/PR records.

Generated outputs such as `target/`, `dist/`, reports, logs, and test results are
not part of the maintained source layout.
