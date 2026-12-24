# Rust 模块

[完整模块说明](RUST_MODULES.md) · [Cargo 工作区成员](../../talos-rs/Cargo.toml)

`common` 维护共享类型、模型接入、文件系统和 Prompt。工具、浏览器与沙箱权限在 `action`，
记忆类型定义在 `cognition`，外部通道在 `perception`。`crates/agent/*`（`talos-agent`、
`talos-agent-kernel`、`talos-agent-provider-*`）保持严格无状态（零 `store`/`sqlx` 依赖），
提供 `AgentProvider` SPI 与 `ProviderInstanceKey`，并通过 `ExecutionEventJournal` 依赖倒置接入持久化。

`orchestration/store`（`talos-store`）是唯一单节点持久化 crate，统一管理
`conf/migrations/sqlite/0001_init.sql`（`sessions`、`projects`、`agents.conversation_session_id` 单向绑定、`agent_nodes` 本地归属缓存等）、Turn JSONL（`TALOS_HOME/data/history/`）、
`turn_usage` 用量记账、`memory` FTS5、`files` 目录、起始于 `1 << 50` 的 `timeline`
序列及旧库只读拒绝；`orchestration/service`（`talos-service`）围绕 `service.rs` 与根域模块（`access/`、`account/`、`computer/`、`config/`、`desktop/`、`file/`、`model/`、`profile/`、`project/`）及七个核心域组织单节点编排：
`agents/`、`sessions/`、`turns/`（单一 Turn 执行路径，含 `session_gate.rs` 本地准入与私有 `invocation/` 负责 `ExecutionEventJournal`、检查点、结算、Dream 与恢复）、`timeline/`、`automation/`、`workspace/` 与 `plugins/`。

`connections/talos-connections`（及 `bin/talos-connections`）为独立连接面（零业务表），
通过 `connectionsEndpoint` / `connections_endpoint` 配置并基于单一 `RELAY_VERSION = 1` 协议提供权威 Computer 注册与目录、租约权威、Preview 子域路由、内存 OAuth state-hash 回调路由与
基于 Relay Media Stream 的远程桌面 WS ticket 路由；`gateway/relay-server` 通过
`RelayAuthority` trait 解耦，提供 `RELAY_VERSION = 1` HTTP/SSE 转发与双向 `RelayLane::Media` 流，零依赖
`talos-connections`/`agent-pb`/`store`。`gateway/core` 提供具体类型 `ServiceGateway`。`app/talos-base` 按 feature 组合运行时（`server` 装配通道与 HTTP 服务，`relay-client` 装配主动 WSS 上行）。`app/talos-files` 保留本地
`data/uploads/` 与 S3 对象存储后端。产品入口位于 `apps/` 与 `bin/`（`talos` TUI、
`app-server`、`talos-server`、`talos-connections`）。
