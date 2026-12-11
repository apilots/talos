# Talos 文档

[English](README.md)

先按改动范围选择对应文档。具体变更设计见[规格注册表](../spec/REGISTRY.md)。

## 架构

- [系统架构](architecture/ARCHITECTURE_zh.md)：系统边界和整体架构
- [运行时架构](architecture/RUNTIME_ARCHITECTURE_zh.md)：Session、Turn、Agent、Subagent 和工具执行
- [客户端架构](architecture/CLIENT_ARCHITECTURE_zh.md)：Web、Desktop、TUI、SDK 和 Gateway 边界
- [错误处理](development/DEVELOPMENT.md#error-handling)：公开错误投影和报告归属

## 参考

- [Plugin 命令行指南（英文）](reference/PLUGIN_CLI.md)涵盖 Skill 与 MCP 安装、离线包和 Marketplace 来源。
- [本地 Agent 评测指南（英文）](reference/BENCHMARKS.md)涵盖评测运行、模型选择和结果解读。
- [工程结构](reference/PROJECT_STRUCTURE_zh.md)：当前仓库目录
- [Rust workspace 模块](reference/RUST_MODULES_zh.md)：当前 Rust workspace 清单

## 开发

- [开发流程](development/DEVELOPMENT_zh.md)：工具、检查、测试和生成产物
- [发布流程](development/RELEASE_zh.md)：版本校验、Tag 和 Release 自动化

## 文档维护

英文文档维护正式契约。组件指引放在组件目录下，现状说明以源码、类型和配置为准。
阶段计划与实际运行结果见[开发指南](development/DEVELOPMENT.md#plans-and-durable-evidence)。
