# Talos 应用工作区

[完整应用指南](README.md)

`web/` 提供 Web UI，`desktop/` 提供 Electron 宿主，`ts-sdk/packages/` 提供
共享类型、浏览器 HTTP/SSE 和 App Server JSON-RPC 客户端。

从仓库根目录运行。Web 开发时在两个终端分别执行 `just dev-server` 和
`just dev-web`。Desktop 使用 `pnpm --dir talos-app desktop:dev`。

- [前端验证命令](README.md#validate)
- [客户端与 SDK 架构](../docs/architecture/CLIENT_ARCHITECTURE_zh.md)
- [协议生成](../docs/development/DEVELOPMENT.md#generated-artifacts)
