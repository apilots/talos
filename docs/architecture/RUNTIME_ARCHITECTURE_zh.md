# Talos 运行时架构

[完整运行时架构](RUNTIME_ARCHITECTURE.md)

`ServiceGateway` 将请求交由 `TalosService` 校验 Session 与目标 Computer 权限，再进入统一的 `turns/` 路径
（`SessionGate` 独占本地并发准入，私有 `turns/invocation/` 承载 `AgentHarness` 与 `ExecutionEventJournal`）。
`talos-base/src/assembly/` 通过 `RuntimeAgentFactory` 与 `&mut ProviderBinder` 装配 `Kernel` 及 ACP（`Codex` / `Claude` / `Pi` / `Antigravity`）Provider；
`agents/retired.rs` 与 `shutdown_runtime_sequence` 统一负责退役实例和宿主关停，`timeline/` 保持严格只读并结合启动、获取所有权与后台非阻塞 `try_pin` 对账完成恢复。

一次 Turn 先在 `SqliteExecutionStore` 准入落盘，再执行与结算，不支持的旧库在只读启动检查阶段直接拒绝。
独立产品通知共享 Timeline 游标并拥有自己的生命周期。

- [Turn 执行](RUNTIME_ARCHITECTURE.md#kernel-backed-turn-execution) · [标题/Dream/子会话与 Fork](RUNTIME_ARCHITECTURE.md#product-notices-share-the-durable-timeline)
- [结算、恢复与所有权交接](RUNTIME_ARCHITECTURE.md#settlement-state-and-recovery)
- [工具能力](RUNTIME_ARCHITECTURE.md#tool-capability-flow) · [MCP](RUNTIME_ARCHITECTURE.md#mcp-implementation-rules)
- [上下文](RUNTIME_ARCHITECTURE.md#context-rules) · [持久状态](RUNTIME_ARCHITECTURE.md#state-rules)
- [Personal Agents](../../spec/feat-064-personal-agents/design.md)
