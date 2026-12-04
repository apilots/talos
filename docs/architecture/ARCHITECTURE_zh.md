# Talos 系统架构

[完整系统架构](ARCHITECTURE.md)

Talos 的产品层定义 Session、Turn、Computer 和 Workspace 的生命周期及权限。
HTTP、Desktop 和 TUI 通过 SDK 使用相同的产品语义。Gateway 负责协议映射，Service
负责业务边界，Store 负责持久状态。

执行在目标 Computer 的 Worker 中进行。Worker 使用 Agent Provider、模型和工具，
通过控制面交付已提交的执行事实。交互客户端消费同一条 Timeline 并通过 History 恢复视图。
内嵌和独立 Worker 共用执行契约。

- [领域模型](DOMAIN_MODEL.md)定义身份、绑定和会话状态。
- [运行时架构](RUNTIME_ARCHITECTURE_zh.md)说明准入、执行和结算。
- [客户端架构](CLIENT_ARCHITECTURE_zh.md)说明 SDK、传输和界面职责。
- [记忆架构](MEMORY_ARCHITECTURE.md)说明设定、记忆与上下文来源。
- [部署指南](../../deploy/README_zh.md)说明节点归属与连接方式。
