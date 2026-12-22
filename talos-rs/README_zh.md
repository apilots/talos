# Talos Rust 工作区

[完整 Rust 指南](README.md)

- `talos` 用于终端交互和命令模式，使用内嵌运行时。
- `talos-server` 提供单节点 HTTP、SSE 和 Web UI，并可通过 WSS 主动连接到 `talos-connections`。
- `talos-connections` 作为独立云端连接面与中继服务，负责 Computer 注册目录、租约与流量转发。
- `app-server` 向 Desktop 提供本地 JSON-RPC。

在仓库根目录运行 `just dev-server` 启动开发服务，用 `just test -p <package>`
验证改动范围内的 Rust 包。

- [Cargo 工作区](Cargo.toml) · [Rust 模块](../docs/reference/RUST_MODULES_zh.md)
- [运行时职责](../docs/architecture/RUNTIME_ARCHITECTURE_zh.md)
- [开发验证](../docs/development/DEVELOPMENT_zh.md)
