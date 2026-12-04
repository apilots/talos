# Rust 模块

[完整模块说明](RUST_MODULES.md) · [Cargo 工作区成员](../../talos-rs/Cargo.toml)

`common` 维护共享类型、模型接入、文件系统和 Prompt。工具与权限在 `action`，
记忆在 `cognition`，外部通道在 `perception`。业务服务、执行协调和 Store 在
`orchestration`，传输适配在 `gateway`。组合入口在 `app`，终端、SDK 与运行
二进制在工作区的 `apps/` 和 `bin/`。
