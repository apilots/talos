# Talos 客户端与 SDK

[完整客户端架构](CLIENT_ARCHITECTURE.md)

Web 通过 Browser SDK 使用 HTTP 和 SSE。Desktop 通过本地 app-server 和类型化
preload 桥接使用相同的领域接口。TUI 通过 Rust SDK 使用共享语义。App Server 的
Rust 定义生成 TypeScript、JSON Schema 和各语言共用的 HTTP 路由清单。
iOS 依赖独立的 [Swift SDK](../../sdk/swift/README.md)，通过 Connections 和 Relay
访问目标电脑的 Gateway。新增语言应遵循[跨语言 SDK 规范](../../sdk/README.md)。

客户端负责界面状态、Timeline 展示和本地交互。Service 与本地运行时验证资源权限并推进
生命周期。Computer 的选择决定读取配置和执行工作所用的节点。

- [SDK 与类型生成](CLIENT_ARCHITECTURE.md#shared-type-pipeline)
- [客户端职责](CLIENT_ARCHITECTURE.md#client-ownership)
- [UI 与流式状态](CLIENT_ARCHITECTURE.md#ui-implementation)
- [Computer 和工作区](CLIENT_ARCHITECTURE.md#computer-selection-and-execution-ownership)
- [公开错误处理](../development/DEVELOPMENT.md#error-handling)
