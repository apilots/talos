# Talos 运行时架构

[完整运行时架构](RUNTIME_ARCHITECTURE.md)

Service 校验 Session 和目标 Computer 的访问权限。Coordinator 选择已注册、可调用
的 Worker。Worker 的 Harness 承接运行、输入和打断，Agent Provider 持有具体执行状态。

一次 Turn 先准入，再执行和结算。已提交的 Agent 事实进入 Timeline 和 History。
恢复和续跑依据已持久化的状态。独立产品通知共享 Timeline 游标并拥有自己的生命周期。

- [Turn 执行](RUNTIME_ARCHITECTURE.md#kernel-backed-turn-execution)
- [结算和恢复](RUNTIME_ARCHITECTURE.md#settlement-state-and-recovery)
- [工具能力](RUNTIME_ARCHITECTURE.md#tool-capability-flow) · [MCP](RUNTIME_ARCHITECTURE.md#mcp-implementation-rules)
- [上下文](RUNTIME_ARCHITECTURE.md#context-rules) · [持久状态](RUNTIME_ARCHITECTURE.md#state-rules)
- [Personal Agents](../../spec/feat-064-personal-agents/design.md)
