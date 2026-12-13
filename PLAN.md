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

## PR #285 · 权限整改（2026-12-13）

| 阶段 | 任务与归属 | 状态 | 验收 |
|---|---|---|---|
| P0 | Worker / Provider · 权限发现 | 已通过 | 沿用 model/list，默认值与执行使用同一配置，不增加逐会话 RPC |
| P0 | Service / SDK · 覆盖与恢复 | 已通过 | 只保存显式选择，恢复默认不影响模型，Server 不推算远端权限 |
| P0 | Web / TUI · 统一交互 | 已通过 | 新建跟随默认，离线不猜权限，显式 Full Access 需确认 |
| P1 | 独立调研 A · Codex | 已调研 | 对照原生模式、工作区边界、网络和审批 |
| P1 | 独立调研 B · Claude Code | 已调研 | 核实模式和工具权限能否表达 Talos 策略 |
| P1 | 独立调研 C · Agy、Pi | 已调研 | 核实 V1 原生能力及实际审批边界 |
| P1 | Provider 适配 | 已通过 | 只映射行为等价的模式，保留原生设置与单次审批，不改厂商配置 |
| 验收 | 主会话 · 本地验收 | 已通过 | 隔离 Rust 1,029 项、传输对照 2 项、Web 1,158 项，协议生成、类型检查和 Clippy 通过 |

### P0 行为

- 会话只保存显式选择。`effectiveMode: null` 继承执行端默认值，客户端从同一目标的 `model/list.defaultPermissionMode` 读取。离线或旧 Worker 未提供时显示未知。
- Web 和 TUI 允许恢复默认，`session/patch` 使用 `resetPermissionMode: true`，不影响模型。切换至 Full Access 需要确认。
- Web 使用 ACP 返回的原生选项。TUI 标识由 Agent 管理，查看历史不启动外部进程。直接向 ACP 提交 Talos 权限会在执行前被拒绝。

### P1 决策与证据

Talos 三档同时约束目录、网络、命令风险与审批。四个适配器均未验证到等价组合。沿用原生选项和审批 ID，不为同名模式推断权限，不修改外部配置。

| 适配器 | 隔离探测 | 映射决策 |
|---|---|---|
| [Codex 2.14.1](https://github.com/agentclientprotocol/codex-acp/blob/56c0e719d02c86999245c9c1a7ebff36a926ad47/src/AgentMode.ts#L56-L112) | V2 会话可切换 read-only、workspace-write、agent、agent-full-access | 沙箱和审批组合与 Talos 不同，保留原生选项 |
| [Claude Code 0.117.1](https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/session-mode.ts#L283-L291) | V2 会话可切换 default、acceptEdits、plan、auto、bypassPermissions | 编辑授权不等于目录限制。发送前核对最终返回的模式 |
| [Agy 1.5.27](https://antigravity.google/docs/ide/extensions/acp/) | V1 握手，未登录建会话被拒 | 仅采用实际返回的选项和审批，不注入跳过审批的启动参数 |
| [pi-acp 0.0.36 / Pi 1.10.0](https://github.com/svkozak/pi-acp) | V1 握手，未登录建会话被拒。源码中 Session Mode 调整思考等级 | 不将思考等级当成权限，扩展交互无法保证所有工具均请求审批 |

以上探测未发送模型消息。Agy、Pi 登录后的选项及四家真实工具强制边界未实测。新旧版本混部待验。
