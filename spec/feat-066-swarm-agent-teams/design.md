# Swarm：固定 Agent 团队与独立协作 Job

状态：第一版设计草案，尚未实现。需求归属：[apilots/talos#279](https://github.com/apilots/talos/issues/279)。
基线：`main` `b863d20c`。本稿是 #279 的固定团队落地方案，不另立需求，不表示原单全部完成。

## 1. 背景与业务流程

复杂任务往往已在源 Session 谈定目标，但现有固定 Agent 私聊和普通 Subagent 无法同时提供可复用团队、跨 Session 分工和共同追踪。把每个人都塞进主聊天又会淹没交付。

用户先在普通或项目 Session 讨论并确定方案。小修复继续用 Subagent；需要可分工、可独立验证的并行工作时，TUI 用 `/swarm @主Agent <任务>` 明确启动。普通 `@主Agent` 可以继续讨论，不自动启动团队。客户端解析指令并解析到稳定 Agent ID，授权和启动由协调服务裁决；不在普通文本中靠正则自动派单。

主对话默认只显示一张 Job 卡、关键状态和主 Agent 整合后的结论。打开 Job 可看计划、任务进展、等待的审批、板上协作原文与证据；主 Agent 的摘要可引用 Task 和看板序号。主 Agent 的团队页也能回看其 Jobs。用户通过主 Agent 调整目标或取消，不需要切换成群聊或挨个找成员。

![业务流程：谈定方案、启动 Job、并行执行、回到源 Session](assets/swarm-product-flow.svg)

## 2. 产品能力

| 对象 | 含义与边界 |
| --- | --- |
| 团队模板 | 挂在主 Agent 名下；使用已有 Personal Agent 标识引用成员及角色，不复制凭证、模型密钥或私有记忆。团队跟主 Agent，项目不拥有团队。 |
| Job | 一次明确启动，对应源 Session、发起者、目标、主 Agent、成员和生效配置的快照。两个来源不同的 Job 即使复用同一成员也彼此隔离。源 Session 不是执行宿主。 |
| Task | Job 下有明确负责人、依赖、输入、预期交付和验收的工作单元。每个 Task 有独立执行 Session 和 Turn 绑定；主 Agent 自身也在该 Job 专属协调 Session 工作，不复用固定私聊。追问同一 Task 沿用它的执行 Session。 |
| 看板 | 每个 Job 一条只追加、有序、可分页的共享消息流。成员在授权范围内看整块板，按成员、角色组或全员寻址，引用序号，不另开不可审计的私信通道。 |

运行中的模板快照是任务身份与可用配置的记录，**不是永久授权**：派单、恢复和读取时重新鉴权。成员禁用、权限撤回或不具备所需能力时显式阻塞，不能悄悄换人、换机或将已有会话改绑。

**第一阶段只做单机：**源 Session、主 Agent 与参与 Task 的成员必须归属同一个 Worker。团队模板可复用，但本阶段的候选成员只显示可同机执行的已授权 Agent；Worker 在启动和派单时都校验，遇到不符合条件的明确提示，不自动换人、换机，也不把本机 Job 降级成跨机 Job。从手机或 Web 看本机 Job 不等于跨机派活，不改变执行归属。

## 3. 技术架构：Worker 协调，中心 Server 不参与本机调度

![第一阶段单 Worker；远期跨机仅经 Server 中继](assets/swarm-worker-topology.svg)

### 一个 Job 只归一个 Worker

- **归属 Worker 是创建 Job 时主 Agent 所在的 Worker。** 在 Worker 内新增 Swarm 协调模块，持有该 Job 的模板快照、计划、状态、Task 绑定、看板序号和未确认的投递意图。团队模板跟随主 Agent 的产品身份，第一版由主 Agent 的 Worker 持有；Server 可通过目录定位，不把成员列表当另一份可写配置。归属 Worker 的既有持久化边界承载 Job 数据，业务状态、看板和投递意图同事务提交。
- **同机不绕中心。** 当主 Agent 和受派成员都在本机，Desktop/TUI 的嵌入式宿主经现有进程内边界访问 Worker；Worker 就地分派给本机 Harness，独立 Task Session、权限和 worktree 仍走原有入口。云 Server 内嵌 Worker 时同理：进程可以相同，职责仍分开。独立部署的 Worker 也运行同一协调模块。
- **后续跨机：中心只做授权中继。** 中心使用已注册的 Worker 身份和现有出站连接转发命令、看板读取/订阅、回传和结果投影；它不规划、不推进状态机、不另写一份看板。执行 Worker B 只保存其执行 Session/Turn、工作区和执行事实；查看看板时读 A 的授权投影，按 A 的序号补读。不能假定现有协议已覆盖任意 Worker 到 Worker 的寻址：跨机阶段先验证路由能力，仅补齐 Swarm 所需的受权转发，不要求节点互拨，也不新增通用消息总线。
- **第一阶段在同一 Worker 内回到源 Session。** 归属 Worker 持有协作事实；源 Session 的现有 Timeline 写入方拥有展示和历史。复用本地产品 Timeline 的授权写入路径，不直写 UI 投影表，也不复制工作 Session。后续若允许源 Session 与 Job 归属不同，再沿同一逻辑入口中继，并保留源侧幂等约束。手机或其他电脑通过中心访问时，仍读该 Job 的归属 Worker。节点离线时明确显示不可达，第一版不自动选举、迁移协调权或假装工作已停止。

### 为什么放在 Worker 的 Agent 运行时

Swarm 紧贴主 Agent 的规划和任务收口：如果将状态机和协作上下文放在中心，执行过程中容易形成反复跨进程取上下文、回传模型或工具事件的链路，长会话还会放大序列化、传输和中心负载。第一版将其放在 Worker 内**与共享 Agent Harness 同一运行时层的独立业务模块**：用 Harness 跑 Session/Turn、消费已提交的执行事实；Swarm 管团队和协作，不改变现有 Provider trait，不让内置、ACP 等 Provider 分别实现看板和调度。

对外是少量 Agent API：保存团队、启动 Job、查询 Job 与按游标读取看板、干预 Job。执行侧使用 Job 限定的内部操作（读板、发定向消息、交付 Task），不公开任意 Worker 互发消息或修改状态的接口。Host 和中心 Server 只作授权、节点路由、中继和产品视图适配。

- 同机派单、同机成员读取和回传无需中心往返；中心断开不阻塞本机协调；完成执行仍取决于本机存储、Provider 和模型端点是否可用。
- 后续跨机只转发有上限的任务描述、引用、增量板事件和必要执行结果。看板按游标分页，允许全量追溯但不在每个 Turn 重灌；不发送整段源 Session、模型输出 token 流或工具原始输出。大结果经现有授权产物通道传引用。
- 把这条边界作为验收而不是性能承诺：用同一 Job 分别在短/长源会话执行，记录中心请求数、收发字节数和派单到接收的耗时。同机协调新增的中心请求数应为零，且不因历史变长而向中心传递会话。用本地确定性 Harness 断开中心验证。跨机阶段另验收中继字节只随协作增量和显式读取增长，恢复后按游标补读。

### 路径与现有接口边界

| 路径 | 第一阶段：单 Worker | 后续：跨机 |
| --- | --- | --- |
| 启动 / 干预 | 本地宿主调用归属 Worker | 中心验证用户与目标，转发到归属 Worker |
| 派单 / 执行结果 | Worker 内复用 Session 准入、Harness 和执行收据 | A 经中心转发给 B；B 以自身执行事实回复 A |
| 看板 / 补读 | 读归属 Worker 的有序记录 | 经中心读取同一记录；断线按序号继续 |
| 结果回原对话 | 本地产品 Timeline 投影 | 通过源 Session 的既有产品入口幂等投影 |

客户端和 HTTP/JSON-RPC 仅适配产品请求；执行端复用现有 Coordinator/Router、`AgentHarness` / `WorkerEnvironment` 端口，不要求每个 Provider 实现 Swarm。ACP V2 仍走原适配；不能创建独立执行 Session 时明确报能力缺失，不复用私聊。技术基线：[Worker/Session 边界](../refactor-046-worker-session-execution/design.md)、[Personal Agents](../feat-064-personal-agents/design.md)、[ACP](../feat-065-acp-harness/design.md)、[Runtime](../../docs/architecture/RUNTIME_ARCHITECTURE.md)。

### 独立执行会话的准入合同

现有 Personal Agent 普通对话绑定固定的 `conversationSessionId`。Swarm 复用 `AgentRef`（Computer ID + Agent ID）、角色配置与底层 Harness，不复用私聊 Session，也不扩大普通 Personal Agent 对话入口的准入范围。

- Job 启动后用主 Agent 的有效配置初始化一个专属协调 Session。Task 在可运行时，以指定成员的有效配置初始化自己的执行 Session，再通过原有 Turn 准入执行。由 Worker 受信路径登记 `job_id / task_id / agent_ref / session_id` 绑定；创建和重送沿同一稳定身份找回绑定，不按 Agent ID 查找或续接通用私聊。
- 复用会话所有权校验、执行门闩、Provider/模型解析、审批和工作区绑定。每个 Session 都校验自身读写权限；写任务须在开启 Turn 前绑定独立 worktree，Agent 配置与模板快照不授予新权限。运行时不支持新建独立会话、缺少授权或隔离失败时，阻塞相关 Task 并告知原因，不回退到已有私聊。这是 Worker 新的内部准入路径，不等同于现有个人 Agent 路由已支持。

### 事件、恢复与边界

1. **启动和派单。** 用户确认目标后创建 Job，使用源 Session + 客户端请求 ID 去重。主 Agent 先产出可见计划、任务归属、依赖和验收；协调层校验成员、依赖无环、并发额度和部署权限，才让独立就绪 Task 并行。第一阶段成员必须与主 Agent、源 Session 同属一个 Worker；不允许跨机派单。多个写任务必须划清所有权并有隔离 worktree 与唯一集成人；没有安全放置条件就暂停或串行。
2. **记录和唤醒。** 看板事件最小字段为 `job_id, seq, kind, sender, recipients, task_id?, reply_to_seq?, timestamp, payload`。结构化事件记录派单、进度、问题、交付、验证、干预。派单、明确点名、依赖满足、需要决策或结果待整合才唤醒；纯进度不唤醒。空闲成员不发模型请求；并发受 Job/Worker 预算、审批和配额约束，不能通过板上消息扩权。队员交付触发主 Agent 汇总或进一步验收，不触发无边界的自动往返。
3. **可靠回传。** 用同一持久化边界写业务状态、看板事实和待投递意图；提交后沿现有路由发送。派单和回传至少可能重送，用 Job/Task/attempt + 稳定请求或事件身份去重。恢复时从已确认的 Session/Turn 与执行事实对账；未知结果保持待核对，不重新开同一工作，不把断流当成功。必须分开记录以下三个状态：
   - **Task 终态**：由执行 Session/Turn 的持久化事实决定。任务成功只是产物可供验收，不代表 Job 完成。
   - **Job 收口**：主 Agent 汇总并核对必要验证；通过后持久化最终摘要、证据引用和待投递意图。检查未跑、审批阻塞、取消未确认都如实展示。
   - **源 Session 投递**：投影使用稳定键 `(source_session_id, job_id, final_summary)`。源侧落盘后才返回收据；重送返回同一条 Timeline 记录。收据未到时显示“工作已完成，摘要待送达”并只重试投递，不重跑 Task 或重复调用主 Agent。源 Session 被删除或授权撤销时显示投递受阻，不改投其他会话，不把待投误报成已送达。
4. **上下文隔离。** 默认向 Task 提供任务描述、明确引用的源消息和当前 Job 的授权看板。需要更多时，通过已有 Session 授权做限量读取；Task 成员身份不授予源会话、其他 Job、Agent 私聊或工作目录的读取权。附件、仓库和写权限分别检查；未来跨机也只传必要上下文和授权产物引用，不自动同步目录。用户可指示暂停新派单、修改计划或请求取消；正在执行的 Turn 仍由原 Worker 确认停止。

## 4. 实现顺序与验收

1. **闭合本机纵切**：Worker 中的团队注册、Job/Task/看板持久化，TUI 明确启动；用确定性 Harness 跑两个独立 Task，主 Agent 汇总回原 Session。先证明执行会话独立、看板可见、用户可追溯，不先造通用工作流引擎。
2. **第一阶段验收**：同一 Worker、同一团队并发跑两个 Job，验证两套协调/执行 Session、看板、权限和写入隔离，不读写原固定私聊。覆盖拒绝异机成员、缺少工作区绑定、依赖唤醒、取消和断开中心后本地模型继续。模拟摘要落盘前失败与落盘后收据丢失，恢复后每个源 Session 各看见一条可点开追溯的摘要，已收口 Task 不重跑。用独立验证核对整体交付。
3. **后续再做跨机验证交接，不计入一期**：例如 A 完成开发后，提交固定 commit 或带摘要校验的构建产物，将清晰的验收项派给有权限的 B 跑 Linux、macOS、iOS 或 Android 验证。B 回传结果与日志引用，A 保持 Job/看板唯一权威。不把同一份日常开发工作区拆到多台机器同时写。届时再验证授权中继、增量补读、失败恢复和产物隔离。Web/Desktop 可单独复用 SDK 扩展查看入口，不依赖跨机执行。

不做群聊、自动临时组队、通用 DAG 编辑器或跨机文件同步；不混入 [#278 Orchestrator](https://github.com/apilots/talos/issues/278) 的单任务模型切换和 [#280 Boost](https://github.com/apilots/talos/issues/280) 的挑战循环。#279 里的临时组队等可继续演进，但不要求固定团队第一版同时交付。
