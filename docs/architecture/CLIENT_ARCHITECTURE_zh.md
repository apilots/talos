# Talos 客户端与 SDK

[完整客户端架构](CLIENT_ARCHITECTURE.md)

Web 通过 Browser SDK 使用 HTTP 和 SSE。Desktop 通过本地 app-server 和类型化
preload 桥接使用相同的领域接口。TUI 通过 Rust SDK 使用共享语义。App Server 的
Rust 定义生成 TypeScript 和 JSON Schema。

客户端负责界面状态、Timeline 展示和本地交互。Service 与 Worker 验证资源权限并推进
生命周期。Computer 的选择决定读取配置和执行工作所用的节点。

- [SDK 与类型生成](CLIENT_ARCHITECTURE.md#shared-type-pipeline)
- [客户端职责](CLIENT_ARCHITECTURE.md#client-ownership)
- [UI 与流式状态](CLIENT_ARCHITECTURE.md#ui-implementation)
- [Computer 和工作区](CLIENT_ARCHITECTURE.md#computer-selection-and-execution-ownership)
- [公开错误处理](../development/DEVELOPMENT.md#error-handling)
