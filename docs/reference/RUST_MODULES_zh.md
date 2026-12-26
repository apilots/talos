# Rust 模块

[完整模块说明](RUST_MODULES.md) · [Cargo 工作区成员](../../talos-rs/Cargo.toml)

`common` 维护共享类型、模型接入、文件系统和 Prompt。工具、浏览器与沙箱权限在 `action`，
记忆类型定义在 `cognition`。`crates/agent/*`（`talos-agent`、
`talos-agent-kernel`、`talos-agent-provider-*`）保持严格无状态（零 `store`/`sqlx` 依赖），
提供 `AgentProvider` SPI 与 `ProviderInstanceKey`，并通过 `ExecutionEventJournal` 依赖倒置接入持久化。

`orchestration/store`（`talos-store`）是唯一单节点持久化 crate，统一管理
`conf/migrations/sqlite/0001_init.sql`（`sessions` 仅持久化 `provider_kind`、可选 `bound_agent_id` 由 `agents.conversation_session_id = COALESCE(tree_root_session_id, session_key)` 只读派生、`projects`、`agent_nodes` 本地归属缓存等）、Turn JSONL（`TALOS_HOME/data/history/`）、
`turn_usage` 用量记账、`memory` FTS5、`files` 目录、起始于 `1 << 50` 的 `timeline`
序列及旧库只读拒绝；`orchestration/service`（`talos-service`）零依赖具体 Provider/LLM crate，围绕 `service.rs` 与根域模块（`access/`、`account/`、`computer/`、`config/`、`desktop/`、`file/`、`model/`、`profile/`、`project/`）及七个核心域组织单节点编排：
`agents/`（含 `RetiredHarnesses` 与 `RuntimeAgentFactory`/`ProviderBinder`）、`sessions/`（含 Dream 维护 `dream.rs`、`title.rs`、`send.rs`、`fork.rs`）、`turns/`（单一 Turn 执行路径，含类型化 `ExecutionCapabilities`/`ExecutionMode`、`session_gate.rs` 本地准入、`dream.rs`/`reflection.rs` 与私有 `invocation/` 负责 `AgentHarness`、`ExecutionEventJournal`、检查点、结算与恢复）、`timeline/`（严格只读查询与提交后广播）、`automation/`、`workspace/` 与 `plugins/`。

`connections/talos-connections`（及 `bin/talos-connections`）为独立连接面（零业务表），
通过 `connections.base_url` 配置；`connectionsEndpoint` 是 Desktop 返回字段，不是 YAML 配置键。基于单一 `RELAY_VERSION = 1` 协议提供权威 Computer 注册与目录、租约权威、Preview 子域路由、内存 OAuth state-hash 回调路由与
基于 Relay Media Stream 的远程桌面 WS ticket 路由；`gateway/relay-server` 通过
`RelayAuthority` trait 解耦，提供 `RELAY_VERSION = 1` HTTP/SSE 转发与双向 `RelayLane::Media` 流，零依赖
`talos-connections`/`talos-store`。`gateway/core` 提供具体类型 `Gateway`。`app/talos-base`（`src/assembly/` 承载 `ExecutionRuntime`/`ExecutionStartup`/`ExecutionManagement`/`ExecutionHost` 与 `acp*` 装配）按 feature 组合运行时（`server` 装配 HTTP 服务，`relay-client` 管理主动 WSS 连接及租约，`gateway/http/src/relay/` 负责请求、响应和媒体适配）。`app/talos-files` 保留本地
`data/uploads/` 与 S3 对象存储后端。产品入口位于 `apps/` 与 `bin/`（`talos` TUI、
`app-server`、`talos-server`、`talos-connections`）。
