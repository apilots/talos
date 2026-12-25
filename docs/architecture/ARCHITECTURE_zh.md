# Talos 系统架构

[完整系统架构](ARCHITECTURE.md)

Talos 的产品层定义 Session、Turn、Computer 和 Workspace 的生命周期及权限。
HTTP、Desktop 和 TUI 通过 SDK 使用相同的产品语义。`ServiceGateway` 负责协议映射，
`TalosService` 负责业务边界（区分普通 Provider Session 与通过 `agents.conversation_session_id`
绑定的 Agent 主会话），`turns/`（`SessionGate` 与私有 `turns/invocation/`）统一推进 Turn 准入与执行，
`talos-store` 负责持久状态，并明确区分用户 Agent（`AgentDefinition` / `bound_agent_id`）、
Agent Provider（`AgentProviderKind` / `ProviderInstanceKey`：`Kernel` 与 ACP `Codex` / `Claude` / `Pi` / `Antigravity`）与 LLM Provider（`LlmProviderRouter`）。

宿主装配位于 `talos-base/src/assembly/`（`RuntimeAgentFactory` + `&mut ProviderBinder`），
向 `TalosService` 注入运行时能力。`timeline/` 对 Store 严格只读并接收提交后广播；交互客户端消费同一条
Timeline 并通过 History 恢复视图。本地与中继访问共用同一执行契约。

- [领域模型](DOMAIN_MODEL.md)定义身份、绑定和会话状态。
- [运行时架构](RUNTIME_ARCHITECTURE_zh.md)说明准入、执行和结算。
- [客户端架构](CLIENT_ARCHITECTURE_zh.md)说明 SDK、传输和界面职责。
- [记忆架构](MEMORY_ARCHITECTURE.md)说明设定、记忆与上下文来源。
- [部署指南](../../deploy/README_zh.md)说明节点归属与连接方式。
