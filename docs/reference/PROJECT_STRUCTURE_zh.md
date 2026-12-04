# Talos 工程结构

[完整目录与事实来源](PROJECT_STRUCTURE.md)

`talos-rs/` 维护运行时和服务端，`talos-app/` 维护界面和 TypeScript SDK，
`talos-e2e/` 维护集成验收，`talos-bench/` 维护模型评测。部署和配置分别在
`deploy/` 与 `conf/`。变更设计通过[规格注册表](../../spec/REGISTRY.md)查找。
