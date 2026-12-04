# 工程结构

[English](PROJECT_STRUCTURE.md)

> Historical translation. The [English document](PROJECT_STRUCTURE.md) owns the current
> 2026-09-07 contracts, diagrams, deployment rules and verification guidance.

本文描述当前仓库的顶层布局。详细 crate 清单参见
[Rust workspace 模块](RUST_MODULES_zh.md)。

## 事实来源

| 事实 | 来源 |
| --- | --- |
| Rust workspace member | `talos-rs/Cargo.toml` |
| JavaScript workspace member | `talos-app/pnpm-workspace.yaml` |
| 常用开发命令 | 根目录 `justfile` |
| 活跃和归档的变更设计 | `spec/REGISTRY.md` |
| E2E 场景发现 | `talos-e2e/run_e2e.sh` 和 `talos-e2e/scenarios/` |
| 部署拓扑 | `deploy/` 资源和 README |

`target/`、`dist/`、report、log 和 test result 等生成输出不属于维护的源码结构。
