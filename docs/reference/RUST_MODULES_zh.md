# Rust workspace 模块

[English](RUST_MODULES.md)

[Cargo workspace](../../talos-rs/Cargo.toml)

## Common

- `crates/common/llm/`：Provider contract 以及 Anthropic、Bailian、DeepSeek、
  Ollama、OpenAI 和 OpenRouter 实现。
- `crates/common/guard-task/`：通用周期任务定义、监督、取消、共享安全 join 与日志；具体业务由所属层实现。
- `crates/common/fs/`：有界且安全的文件系统操作。
- `crates/common/prompt/`：Prompt 和动态 Context 构建。
- `crates/common/types/`：共享领域与 API 对象。

## Infrastructure 与 Capabilities

- `crates/infra/`：错误、配置、日志、存储、认证和自动化。
- `crates/perception/channels/`：外部 Channel adapter。
- `crates/cognition/memory/`：记忆持久化和检索行为。
- `crates/action/`：工具、Skills、Plugin、MCP、权限策略和沙箱执行。

## Orchestration 与 Gateway

- `crates/orchestration/store/`：数据库 Record 和 Store 接口。
- `crates/orchestration/service/`：面向产品的 Application Service facade。
- `crates/orchestration/router/` 和 `coordinator/`：Agent binding 和分发。
- `crates/orchestration/agent/` 和 `agent-kernel/`：Runtime contract 和模型驱动执行。
- `crates/gateway/`：共享 Gateway API、HTTP、JSON-RPC app-server 和协议定义。

## 组装与入口

- `crates/app/talos-base/`：供产品二进制和 embedded client 复用的 Runtime 组装。
- `crates/app/talos-worker/`：供 embedded 与独立 Host 复用的 Agent 执行组装。
- `crates/app/talos-upgrade/`：Release upgrade 能力。
- `apps/sdk/` 和 `apps/sdk-embedded/`：协议与进程内 Rust SDK。
- `apps/tui/`：`talos` 终端产品。
- `bin/app-server/`：本地 JSON-RPC adapter 二进制。
- `bin/talos-server/`：HTTP 和 Web UI server 二进制。
- `bin/talos-worker/`：独立 Agent worker 二进制。

Workspace member 变化时，应在更新 `Cargo.toml` 后，同步更新本文和英文版本。

- `crates/action/browser/`：Worker 浏览器状态、私有调用/输入 fencing 与 Docker/native 后端；注入的宿主端口不依赖 gateway，JSONL 关联与媒体消费属于 app-server。
