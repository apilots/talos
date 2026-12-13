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
| P1 | Provider 适配 | 已通过 | 按原生会话实际返回的选项映射，保留原生设置与单次审批，不改厂商配置 |
| 验收 | P1 本地验收 | 已通过 | 隔离 Rust 1,029 项、传输对照 2 项、Web 1,159 项。覆盖四家模拟进程、模式覆盖与恢复、Agy 拒绝不支持的 Full access |

### P0 行为

- 会话只保存显式选择。`effectiveMode: null` 继承执行端默认值，客户端从同一目标的 `model/list.defaultPermissionMode` 读取。离线或旧 Worker 未提供时显示未知。
- Web 和 TUI 允许恢复默认，`session/patch` 使用 `resetPermissionMode: true`，不影响模型。切换至 Full Access 需要确认。
- Web 复用 Talos 三档权限和现有审批。未映射项不可选，固定权限只读。TUI 查看历史不启动外部进程。

### P1 权限映射

| Provider | Ask for approval | Approve for me | Full access |
|---|---|---|---|
| [Codex 2.14.1](https://github.com/agentclientprotocol/codex-acp/blob/56c0e719d02c86999245c9c1a7ebff36a926ad47/src/AgentMode.ts#L56-L112) | `workspace-write` | `agent` | `agent-full-access` |
| [Claude Code 0.117.1](https://github.com/agentclientprotocol/claude-agent-acp/blob/b8e62260816aa7dcc0840cc4b2cd2dedc758bb78/src/session-mode.ts#L283-L291) | `default` | `auto` | `bypassPermissions` |
| [Agy 1.5.27](https://antigravity.google/docs/ide/extensions/acp/) | `default` | `auto` | 会话不支持切换 |
| [pi-acp 0.0.36](https://github.com/svkozak/pi-acp) | 不支持 | 不支持 | 固定展示，沿用原进程权限 |

- Provider 只公布当前原生选项支持的映射。未公布时沿用原生默认值，显式请求不支持的权限会被拒绝。原生 Agent 负责实际沙箱和审批。
- Agy 已隔离实测四个会话模式。另两个模式 `accept-edits` 只免确认工作区文件编辑，`plan` 用于规划。切换 `turbo` 返回 `-32602`。仅当已有启动参数明确跳过审批时按固定 Full access 处理。Talos 不添加该参数。
- Pi 的思考等级、Codex 的 `read-only` 和 Claude 的 `acceptEdits`、`plan` 保留原意。恢复默认时使用覆盖前的原生模式，单次审批不改变会话权限。
- 本轮 Agy 未发送模型消息。真实工具执行边界和新旧版本混部待验。

## 原生会话标题 · 2026-12-13

- 已完成。ACP Provider 接收 V2 和协商后 V1 的 `session_info_update.title`。Workspace 优先用嵌入资源传递，纯文本放在用户输入后，标题剔除上下文。Talos 不为 ACP 追加模型调用。
- 已完成。Worker 复用现有标题留存与重放，Server 仅更新默认标题。首次查询最多等 500 ms，迟到的标题在同一连接下次成功结算时读取。
- 已验证。隔离目录中用模拟进程覆盖 V2 回合结束后上报、V1 截断文本、RPC 与本地读取、保留手动标题及无额外用量。Codex、Claude Code、Pi 已检查会话标题和历史。原生标题不可用时取注入前的用户正文，不发额外请求。

## Web 模型选择和审批 · 2026-12-13

| 状态 | 场景 | 验收结果 |
|---|---|---|
| 已完成 | 目录和选择器 | 复用 ModelInfo、ModelSelection 和同一模型控件。创建前按 Provider 查询，绑定后按 Agent 查询。 |
| 已完成 | 默认行为 | Settings 通过配置管理 API 保存到所选 Worker 的 agent.providers。创建时可覆盖模型和思考深度，此后 Provider 锁定。普通对话保留项目入口，Agents 使用固定会话。 |
| 已验证 | 模型与思考 | Talos 项目会话、Codex Light、Pi Flash 首轮与续轮 Off、Claude Code 已实测。权限和思考档位由执行端公布。 |
| 已验证 | 交互与历史 | Claude 审批刷新后批准、拒绝、PNG 输入和 Library。重启后检查标题和原生历史。 |
| 受限 | Agy | 未发送真实模型消息。 |

## Worker 上的 Agent Provider 默认配置 · 2026-12-13

| 状态 | 任务与归属 | 依赖和结果 |
|---|---|---|
| 已完成 | 配置与存储 · infra/config | 复用配置锁和 YAML 局部更新，按 Provider 保存或重置，保留其他配置及注释。 |
| 已完成 | 管理接口 · common、gateway、service、Worker Manager | 扩展 config/get 和 config/update。Server 校验管理权限并路由，Worker 校验、落盘、发布。 |
| 已完成 | 运行时 · Worker、Agent Harness | 与存储并行，复用模型目录和权限映射。会话显式模型优先，其次为 Agent、Worker 和执行端默认值。 |
| 已完成 | 设置与对话 · SDK、Web | 复用配置编辑器和选择控件。删除浏览器偏好读写，不把旧偏好导入 Worker。创建后锁定 Agent Provider。 |
| 已验证 | 联调 · 隔离开发环境 | 保存 Talos 和 Codex，重启后换浏览器创建 Agent，用模拟 ACP 进程验证继承和会话覆盖。单项重置保留其他配置及显式选择。三组非法配置均返回 400，YAML 未变。 |

验证范围为本地 dev YAML、TLS 注册的个人 Worker、Web 和模拟 ACP 进程。本次未调用真实模型。

本地检查通过。Rust 850 项、Web 606 项，另通过 Clippy、协议生成和前端仓库检查。

## 工作区文件与原生会话恢复 · 2026-12-13

| 状态 | 场景 | 验收结果与边界 |
|---|---|---|
| 已验证 | Claude Code 写入文件 | 无项目会话成功结束后，按已完成前台工具的 ACP Diff Add 导入符合文件策略的工作区产物。三份文件均在 Library 可见，内容与原件一致。 |
| 已验证 | 历史与任务恢复 | 重启服务后可读原生历史，文件未重复入库。可控 ACP V2 进程重连后重新报告原任务，可继续查看和取消，未重发 prompt。 |
| 已验证 | Claude 正常关闭 | 适配器回复关闭时，独立进程组里的 Shell 可能仍在退出。先对可取消的终端调用 `terminal/cancel`，最后一次确认后留 250 ms，再关闭会话并由 SDK 回收。隔离 App Server、真实 Claude ACP 和本地模拟模型下，停止任务、关闭会话、删除 Agent、退出服务均未留下测试命令。 |
| 上游受限 | Claude ACP 0.117.1 被强杀 | 强杀后，命令可能存活但 `session/resume` 返回空列表。同一 Talos 会话保留断线前活动任务的标识，未重新报告的显示为状态未知，不提供停止按钮，不重放命令。Worker 冷启动仅依据新快照。无原生句柄时无法代停。 |
