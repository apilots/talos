# Swarm：固定 Agent 团队与独立协作 Job

状态：第一版设计草案，尚未实现。需求归属：[apilots/talos#279](https://github.com/apilots/talos/issues/279)。
基线：`main` `b863d20c`。本稿是 #279 的固定团队落地方案，不另立需求，不表示原单全部完成。

## 场景

用户先在普通或项目 Session 讨论并确定方案。小修复继续用 Subagent；需要可分工、可独立验证的并行工作时，TUI 用 `/swarm @主Agent <任务>` 明确启动。普通 `@主Agent` 可以继续讨论，不自动启动团队。客户端解析指令并解析到稳定 Agent ID，授权和启动由协调服务裁决；不在普通文本中靠正则自动派单。

主对话默认只显示一张 Job 卡、关键状态和主 Agent 整合后的结论。打开 Job 可看计划、任务进展、等待的审批、板上协作原文与证据；主 Agent 的摘要可引用 Task 和看板序号。主 Agent 的团队页也能回看其 Jobs。用户通过主 Agent 调整目标或取消，不需要切换成群聊或挨个找成员。

## 四个业务对象

| 对象 | 含义与边界 |
| --- | --- |
| 团队模板 | 挂在主 Agent 名下；使用已有 Personal Agent 标识引用成员及角色，不复制凭证、模型密钥或私有记忆。团队跟主 Agent，项目不拥有团队。 |
| Job | 一次明确启动，对应源 Session、发起者、目标、主 Agent、成员和生效配置的快照。两个来源不同的 Job 即使复用同一成员也彼此隔离。源 Session 不是执行宿主。 |
| Task | Job 下有明确负责人、依赖、输入、预期交付和验收的工作单元。每个 Task 有独立执行 Session 和 Turn 绑定；主 Agent 自身也在该 Job 专属协调 Session 工作，不复用固定私聊。追问同一 Task 沿用它的执行 Session。 |
| 看板 | 每个 Job 一条只追加、有序、可分页的共享消息流。成员在授权范围内看整块板，按成员、角色组或全员寻址，引用序号，不另开不可审计的私信通道。 |

运行中的模板快照是任务身份与可用配置的记录，**不是永久授权**：派单、恢复和读取时重新鉴权。成员禁用、权限撤回或不具备所需能力时显式阻塞，不能悄悄换人、换机或将已有会话改绑。

## 技术架构：Server 协调，Worker 执行

```text
TUI / Desktop / Web ── 启动、查看、干预 ──> Talos Service / Swarm 协调
                                                 │
                                Job/Task/看板/进度游标/派单意图
                                                 │
                                      现有 Coordinator / Router
                                      ┌──────────┴───────────┐
                                  Worker A              Worker B
                             主 Agent / Task Sessions   Task Sessions
                               Harness、Workspace      Harness、Workspace
```

- **Swarm 协调是 Talos Service 的产品业务**，由 Server 宿主承载，统一负责团队成员关系、Job/Task 状态、看板、授权、依赖与并发调度、恢复和结果投影。既不塞进 HTTP/JSON-RPC handler，也不塞进 Cloud Management Control Plane。Desktop/TUI 的嵌入式宿主复用同一 Service 和协调实现；单机不是另一套协议，跨机也不需要 Worker 互连。
- **Worker 是执行事实的权威**：本地 Agent 定义、Harness、执行 Session/Turn、Workspace、工具和文件权限留在 Worker。复用现有 Coordinator 路由、`AgentHarness` / `WorkerEnvironment` 端口、Session 准入及 Turn 执行收据；不要求每个 Provider 实现 Swarm。ACP V2 仍通过现有适配；不能建立独立执行 Session 的 Provider 要明确报能力缺失，不去碰固定私聊。
- Service 持久化业务状态与协作记录，Worker 持久化执行历史。看板是 **Job 内共享协作面的来源**，不是另一个执行历史库。源 Session 的 Timeline 只展示 Job 状态与最终汇报引用，不搬运、伪造或合并各 Worker 的历史。相关基线：[Personal Agents](../feat-064-personal-agents/design.md)、[ACP](../feat-065-acp-harness/design.md)、[Runtime](../../docs/architecture/RUNTIME_ARCHITECTURE.md)、[客户端架构](../../docs/architecture/CLIENT_ARCHITECTURE.md)。

## 事件、恢复与边界

1. **启动和派单。** 用户确认目标后创建 Job，使用源 Session + 客户端请求 ID 去重。主 Agent 先产出可见计划、任务归属、依赖和验收；协调层校验成员、依赖无环、并发额度和部署权限，才让独立就绪 Task 并行。优先同机但尊重 Agent 所在 Worker；不能把成员无声迁移到另一台电脑。多个写任务必须划清所有权并有隔离 worktree 与唯一集成人；没有安全放置条件就暂停或串行。
2. **记录和唤醒。** 看板事件最小字段为 `job_id, seq, kind, sender, recipients, task_id?, reply_to_seq?, timestamp, payload`。结构化事件记录派单、进度、问题、交付、验证、干预。派单、明确点名、依赖满足、需要决策或结果待整合才唤醒；纯进度不唤醒。空闲成员不发模型请求；并发受 Job/Worker 预算、审批和配额约束，不能通过板上消息扩权。队员交付触发主 Agent 汇总或进一步验收，不触发无边界的自动往返。
3. **可靠回传。** 用同一持久化边界写业务状态、看板事实和待投递意图；提交后沿现有路由发送。派单和回传至少可能重送，用 Job/Task/attempt + 稳定请求或事件身份去重。恢复时从已确认的 Session/Turn 与执行事实对账；未知结果保持待核对，不重新开同一工作，不把断流当成功。Job 的完成要求交付已整合且必要验证通过；检查未跑、审批阻塞、取消未确认都清楚展示。最终汇报按 Job 去重，只投影到其来源 Session。
4. **上下文隔离。** 默认向 Task 提供任务描述、明确引用的源消息和当前 Job 的授权看板。需要更多时，通过已有 Session 授权做限量读取；Task 成员身份不授予源会话、其他 Job、Agent 私聊或工作目录的读取权。附件、仓库和写权限分别检查；跨机传必要上下文和授权产物引用，不自动同步目录。用户可指示暂停新派单、修改计划或请求取消；正在执行的 Turn 仍由原 Worker 确认停止。

## 实现顺序和验收

1. **闭合本机纵切**：Service 中的团队注册、Job/Task/看板持久化，TUI 明确启动；用确定性 Harness 跑两个独立 Task，主 Agent 汇总回原 Session。先证明执行会话独立、看板可见、用户可追溯，不先造通用工作流引擎。
2. **补齐生命周期**：同一团队并发跑两个 Job，不串消息、Task 或权限；重启后验证去重、断线恢复、依赖唤醒、审批与取消；用独立验证核对合并后的交付，不以各 Task 单独成功代替整体成功。
3. **接通跨机和其他入口**：使用同一调度接口派给第二台已授权 Worker，验证离线恢复、授权撤回与文件隔离；Web/Desktop 复用 SDK 查看 Job，看板支持按成员和任务分页检索。跨机并行写同一工作区须另有明确产物交接机制。

不做群聊、自动临时组队、通用 DAG 编辑器或跨机文件同步；不混入 [#278 Orchestrator](https://github.com/apilots/talos/issues/278) 的单任务模型切换和 [#280 Boost](https://github.com/apilots/talos/issues/280) 的挑战循环。#279 里的临时组队等可继续演进，但不要求固定团队第一版同时交付。
