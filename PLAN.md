# ACP 合并后整改计划

基线 `effc50e3c` · 2026-12-12 · 本地验证通过

仅覆盖合并后的代码。依据 [ACP 设计](spec/feat-065-acp-harness/design.md) 和 [分层约定](spec/refactor-051-architecture-upgrade/design.md)。既有架构升级的统计保留在 [消融记录](spec/refactor-050-codebase-simplification/execution-plan.md)。

## 执行边界

Server 记录选择并路由到所属 Worker。RPC 和 Lib 共用 WorkerExecution，按 Agent ID 通过 AgentRouter 找到 AgentHarness。Harness 负责准入、持久化和结算。Kernel 与 ACP 各自在 Provider 内应用配置、维护原生资源。保留单份路由索引、四个可选厂商包、公共模型校验和有效的跨入口回归。

## 第一阶段 · 并行修复

| 编号 | 负责人及文件归属 | 状态 | 验收条件 |
|---|---|---|---|
| A1 | A · agent/harness 执行和结算 | 已完成 | 回复已准入后被取消、等待写入失败，原生审批可释放。未准入的回复不误取消。压缩中止有可回放的终态 |
| A2 | A · talos-worker/ingress、Manager 活动入口 | 已完成 | 共享目录内实时审批保留进程所有权，持久等待可接管。原生历史和分叉保护源会话，任务查询与单项取消仍可并行 |
| B1 | B · agent/provider-acp、ingress/acp_tests.rs | 已完成 | V1 无关闭能力时，旧请求的迟到消息不进入下一轮 |
| B2 | B · 原生回放 | 已完成 | 两种协议边接收边处理，预览上限为 2 MiB，RPC 和 Lib 一致。分叉只保留所需游标 |
| C1 | C · talos-app/web | 已完成 | 普通会话和 Agents 正确选择模型目录。原生能力未确认时消息排队，失效设置可恢复默认 |
| C2 | C · apps/tui | 已完成 | 固定会话续问不附加项目、目录或 Kernel 选择，新会话保留目录。原生会话不打开 Kernel 模型和权限菜单，手动插入消息前检查能力 |
| D1 | 主会话 · Service、公共上下文、Kernel Provider | 已完成 | 区分默认和显式权限，Worker 按 Agent 配置应用默认值，原生 Provider 自管权限 |
| D2 | 主会话 · Kernel、Manager、Workspace、公共协议与类型 | 已完成 | 清理重复装配、空分支、无用入口、空请求和重复转换，保持对外行为 |

A、B 复用现有 Session、审批与任务接口。C 复用模型目录和能力查询。D 复用权限枚举的未指定值，两个空列表请求改用已有的 Empty 消息，字段编号不变。

## 第二阶段 · 联合验证

| 依赖 | 状态 | 结果 |
|---|---|---|
| A + B + D | 已通过 | Rust 11 个包联合测试 991 项，覆盖 RPC/Lib、审批取消、压缩、共享目录、回放、分叉和模型权限 |
| B + D | 已通过 | 关闭 ACP 的 Worker 测试 169 项。运行依赖树仅含 Kernel Provider，开启后增加 ACP 公共包及四个厂商包 |
| C + D | 已通过 | Web 201 个测试文件共 1,153 项，TUI/CLI 287 项已计入联合测试。仓库检查、类型检查和 lint 通过 |
| 自审 | 已完成 | 保留单份执行索引和准入流程。完成格式检查、相关包 Clippy 和差异检查 |

测试使用 Nextest 创建的独立 `TALOS_HOME`，日志在工作树 `.tmp/verify-main`。Codex、Agy、Pi、Claude Code 通过模拟进程验证，未连接真实账号。

## 边界与后续

- 未传权限时，Kernel 按执行端配置运行。Web 新建普通会话仍会提交界面选中的权限，初始为 Full Access。
- 未显式配置权限的会话，`SessionInfo` 仍按 Server 默认值展示。远端配置不同可能导致显示偏差。后续需单独对齐展示契约，执行不读取该展示值。
- 本轮仅做本地验证。未验证跨版本 Server 与旧 Worker 混合部署，也未运行远端 CI。
