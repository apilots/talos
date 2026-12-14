# Swarm：共享看板的多 Agent 并行协作

状态：详细设计草案（已收敛至可落地契约，待维护者审批实施）。
需求归属：[apilots/talos#279](https://github.com/apilots/talos/issues/279)。
基线：`main` `b863d20c`。

## 1. 背景、定位与核心架构决策

跨模块、多文件或需要“实现 + 独立验证”的并行工作，当前在 Talos 中面临三个痛点：单对话串行慢、用户手开多个会话反复贴上下文且人工合并不易追溯、现有 `Subagent` 强制同 Agent 克隆且树状阻塞等待，成员之间无法水平协同、也缺乏写隔离与集成落地约束。

`/swarm <任务>` 将当前对话切换为协调者（Coordinator），在共享的只追加看板（Board）上以公开 Brief 拆分并派发具名成员（Named Member），并发运行独立执行会话与可选隔离 worktree，并通过 `@mention` 事件驱动唤醒与独立 Verifier 闭环验证，最终由 Coordinator 集成汇报。Swarm 聚焦**同一任务内的横向并行吞吐与可审计协同**，区别于普通 `Subagent`（单点树状外包）、[#278 Orchestrator](https://github.com/apilots/talos/issues/278)（单执行流内规划/执行模型切换）与 [#280 Boost](https://github.com/apilots/talos/issues/280)（紧耦合问题的挑战-改进循环）。

本方案对比原草案做三项关键架构收敛，以消除双真相源和过重的前期基建：

1. **去刚性 `Task` DAG 状态机，以 `Member + Board + @mention` 替代。**
   - 若同时存在“看板自由消息流（拆活、打回返工、追问确认）”与“数据库刚性 Task 状态机（`Pending / Ready / Running / ReadyForReview / Accepted` + 显式依赖边）”，两者极易出现双真相源，且实质是在提前建造工作流引擎，违背 `#279` “Scheduling lives on the board”的原则。
   - 本设计用 **Named Member（1:1 绑定独立执行 Session 与可选独立 worktree）+ 板上公开 Brief + `@mention` 事件唤醒** 替代 Task 实体：成员干完即进入 `waiting`（0 token 休眠）；返工、追问或阶段交接直接 `@member` 在其原 Session 原地续跑。若 UI 需要展示进度清单，作为看板状态的**只读视图投影**呈现，不驱动派单。
2. **轻量 `Swarm` 实例边界，一期由当前源 Session 直接充当 Coordinator。**
   - 保留 `swarm_id` 作为协作实例边界，用于隔离同一源对话的多次 `/swarm`、保护 Personal Agent 的固定私聊 `conversationSessionId`、以及在源对话 Timeline 折叠展示一张 Swarm 卡片。
   - 一期不再另起“脱离源 Session 的独立 `@主Agent` 协调 Session + 跨双 SQLite 库 Outbox 异步回传摘要”；原“固定团队模板”降格为**可选预设（`TeamPreset`）**，一键带入已有 Personal Agent 角色，临时组队与固定团队共用同一底座。“异步委托给 `@主Agent` 团队”留作二期上层能力。
3. **编排归属 M2（`talos-service`），复用 Subagent 底层但不套用其上层限制。**
   - 现有 `SubagentService`、`Goal` / `Loop` / `Automation` 均位于产品编排层 `talos-service`。Swarm 在 `talos-service` 中作为与 `SubagentService` 并列的兄弟服务 `SwarmService` 实现，直接复用 `SessionService`、`TurnService`、`TimelineEventService`、`RespondUserAction` 审批流、Turn 中断与 `RunCleanupUnconfirmed` 清理逻辑。
   - 仅在 M3（`talos-agent` / `talos-worker`）补充 `SessionTreeIdentity::Swarm` 准入与 `WorkerWorktreeService` 的 `Land` / `land-before-remove` 守卫。依据 [refactor-046](../refactor-046-worker-session-execution/design.md)，本机 TUI / Desktop 进程内自带完整的本地 `talos-service` 与内嵌 `TalosWorker`，因此**本机协作 100% 离线、零云端往返**；云端 / 独立 Worker 场景仅经 `talos-service` 转发轻量看板元事件，执行历史、检查点与上下文仍保留在对应 Worker 本地。

## 2. 核心领域对象与产品交互流程

![业务流程：启动确认、看板协作、独立验证与集成收口](assets/swarm-product-flow.svg)

### 2.1 四个最小原语

| 对象 | 含义与边界 |
| --- | --- |
| `Swarm` | 一次 `/swarm` 协作实例，绑定源 `coordinator_session_id`、目标、成功标准、并发上限、预算上限、确认状态与名册。协调者不亲自做成员的技术实施工作，只负责拆解、裁决、集成与向用户汇报，保持对用户的实时响应。 |
| `Member` | 稳定具名成员（如 `@parser`、`@api-tests`、`@verifier`、`@fix-1`），1:1 绑定一个独立执行 Session。可引用已有 Personal Agent（`agent_id`）或默认助手配置，但绝不复用其固定私聊 Session，也不复制密钥或私有记忆；派单与恢复时按当前权限实时鉴权。 |
| `Board` | 每个 `Swarm` 一条只追加、单调递增序号（`seq`）、可分页的共享消息流。全员在授权范围内可见，无成员间私信通道；消息支持 `@member` / `@role` / `@all` 寻址、引用 `reply_to_seq` 与结构化状态标记。 |
| `TeamPreset`（可选） | 挂在用户/主角色下的可选成员清单预设，记录常用成员名、角色职责、`agent_id` 与默认工作区策略；只是快捷输入，不具备独立授权或执行身份。 |

### 2.2 端到端交互契约

1. **显式触发与启动前确认门闩：**
   - 用户在对话中输入 `/swarm <task>`（或 `/swarm @<preset> <task>`）创建处于 `PendingConfirmation` 态的 Swarm 实例（`coordinator_session_id` 进入协调模式）；普通 `@agent` 对话不自动触发 Swarm。
   - 实质扇出（`add` 首个成员）前，Coordinator 必须调用 `swarm(plan_preview)` 持久化并向用户展示：**协作目标、成功标准、计划分工（含每名成员的拟拥有路径与排除范围）、并发上限（`max_concurrency`）以及消耗警告（每名成员为独立 Agent，总消耗随并发线性增长）**；遇到紧耦合不适合并行的任务时如实说明，不强行拆成伪并行。
   - 确认门闩：若用户尚未确认（`plan_confirmed = false`），任何 `swarm(add)` 调用均被拒绝并返回 `ErrorCode::Conflict`，防止 LLM 在同一 Turn 内未经用户看到计划就擅自扇出。用户在确认卡点击确认（`swarm/confirm`）或在下一轮对话明确回复批准后，Coordinator 才可实际创建并启动成员。
2. **公开 Brief 派单与独立验证：**
   - 每名新加入成员都在看板收到一条公开 Brief，结构化包含：`owned_paths`、显式 `exclusions`、前置依赖约定、完成定义（DoD）、必跑检查与期望交付证据。
   - 按风险与工作面积配置独立 Verifier（默认建议每 2–4 名写成员配置 1 名独立 Verifier，可配置），由其对照原始需求审查集成后 diff、实跑检查并将缺陷通过看板直接退回责任成员修复并复验。
3. **双通道用户干预与可观测面板：**
   - **主对话通道（对 Coordinator）**：用于调整范围、优先级、询问全局进度、切换 `waiting` 成员模型或请求停止；源对话内仅渲染一张紧凑的 Swarm 卡片（运行态、成员计数、待处理审批计数、最终证据摘要），不被几十条内部消息淹没。
   - **成员直达通道（对单个 Member）**：用户可在 Swarm 面板中直接向某名成员发消息以回答其提问或补充指示（`swarm/message_member`）；**该直发消息仅到达目标成员 Session，不写入共享看板**。工具审批仍通过结构化 `RespondUserAction` 解决。范围变更则必须经 Coordinator 发布到看板，并暂停受影响成员的冲突写入直至确认新边界。
   - **看板与名册视图**：Roster 实时展示每个成员的状态（`working` / `waiting` / `paused_*` / `removed`）、最后一条发帖序号及当前模型；Board 支持游标分页（正序补读 `after_seq` 与逆序翻页 `before_seq`）、跳至首条或末条、原地展开单帖、按作者或接收人过滤以及 Follow 自动追踪最新帖。
   - **审批聚合**：待处理工具审批在 Swarm 卡片与面板中聚合计数，支持一键跳转并直接解决（复用现有 `RespondUserAction`），无需退出主对话或终止 Swarm。
4. **证据化收口：**
   - 禁止无证据的“全部完成”报告。最终汇报必须严格区分：**已验证完成项、失败检查、跳过检查、未解决阻塞**，并列出实跑检查名称、关键计数（测试包/文件变更/迁移数）与实测 Token/资源消耗。

## 3. 系统架构与模块落点

![架构拓扑：M2 SwarmService 编排，M3 Worker 执行与 Worktree 隔离](assets/swarm-worker-topology.svg)

| 模块 / Crate | 职责边界 |
| --- | --- |
| `talos-types`（`crates/common/types/`） | 新增 `SessionTreeIdentity::Swarm` 变体、Swarm 状态/成员/看板/预设 DTO，扩展 `WorktreeCommand::Land`（目标修订与 diff 统计）和 `WorktreeCommand::Remove`（增加未集成校验/强制丢弃标志），以及 `ToolSelectionRequest` 的 Swarm 角色上下文。 |
| `talos-agent-api`（`crates/common/agent-api/`）与 `agent-pb` / `agent-protocol` | 在 `SystemNoticeContent` 新增 `SwarmCard`（复用 `GitPlacement` 通知投影模式）投影源 Session 卡片；同步更新 `agent-pb`（`execution_types.proto` 的 `AgentSessionTree` 与 `fs.proto`）及 `agent-protocol/src/harness_pb/context.rs` 的 `Swarm` 树身份编解码。 |
| `talos-store`（`crates/orchestration/store/`）与 `conf/migrations/sqlite/` | 新增 Swarm 持久化 Store 与 SQLite migration（4 张 Swarm 表 + `sessions` 表的 `Swarm` 树身份字段扩展）。 |
| `talos-service`（`crates/orchestration/service/`） | 新增 `SwarmService`（与 `SubagentService` 并列）：负责生命周期、看板原子序号分配、事件驱动唤醒、Coordinator 合并唤醒队列、Stall Monitor、Quota/Auth 暂停恢复、模型切换、审批聚合、与 `TurnService::finish_turn` / `submit_user_action` 挂钩、以及 `ResourceAccessService` 对 Swarm 审批/历史的授权。 |
| `talos-tools`（`crates/action/tools/`）与 `talos-base`（`crates/app/talos-base/`） | 新增 `SwarmControl` trait 与 `swarm` / `board_post` / `board_read` 工具；按 `ToolSelectionRequest` 角色过滤可见工具（普通会话全隐藏，Member 隐藏 `swarm`，Coordinator 全可见）。`talos-base` 提供 `ApplicationSwarmControl` 委派给 `TalosService`，并在 `application_runtime.rs` 本地资源装配路径注入。 |
| `talos-agent`（`crates/agent/harness/`）与 `provider-kernel` | `harness/context.rs` 支持 `SessionTreeIdentity::Swarm` 准入与 Personal Agent 私聊/项目目录限制豁免；`provider-kernel/src/execution.rs` 穷举匹配 `SessionTreeIdentity::Swarm` 并解析到成员自身的 `session_id`（而非 `coordinator_session_id`）。 |
| `talos-worker`（`crates/app/talos-worker/`） | `runtime.rs` / `resource_binding.rs` / `resource_tools.rs` 传递 `SwarmControl` 到 `ToolContext`（独立远程 Worker 二期再补 `resources.proto` 与 `ingress/resources.rs`）；`workspace/fs/worktree_service.rs` 为 `Swarm` 写成员按各自 `session_id` 独立认领 worktree 并实现 `Land` 与 `land-before-remove`。 |
| `talos-app-protocol`、`talos-gateway`、`talos-app-server`、`talos-sdk` / `sdk-embedded`、`talos-tui` | 暴露 Swarm JSON-RPC 契约（改后执行 `just gen-app-protocol`），打通 Gateway/AppServer/SDK 转发，在 TUI 实现 `/swarm` 启动确认、Swarm 卡片、Roster/Board 面板与审批跳转。 |

### Provider 兼容边界（保持 `AgentProvider` trait 不变）

- **代码现状**：`KernelAgentProvider` 通过 `ToolRegistry` 消费 `SwarmControl` 工具；而 `AcpProvider`（`crates/agent/provider-acp/`）运行外部 CLI/Agent 进程，**不接入 `ToolRegistry`**。
- **一期策略（Kernel-only）**：Swarm 成员与协调者一期限定使用 Kernel Provider。若团队预设或指定成员为外部 ACP Provider，在 `add` 校验阶段即以 `ErrorCode::ProviderUnavailable`（或 `InvalidRequest`）显式阻塞并说明原因，不静默回退到固定私聊或降级能力。
- **二期扩展（兼容 ACP）**：由 Worker 暴露一个仅绑定当前 `swarm_id` + `member_token` 的本地受权 MCP Server，在启动 ACP Session 时自动注入；从而在不修改 `AgentProvider` trait、不让各 Provider 分别实现看板的前提下，让 Codex / Claude / Pi / Antigravity 也能读写同一块看板。

技术基线参考：[Worker/Session 边界](../refactor-046-worker-session-execution/design.md)、[Personal Agents](../feat-064-personal-agents/design.md)、[ACP](../feat-065-acp-harness/design.md)、[Subagent 准入](../fix-013-subagent-admission/design.md)、[Runtime 架构](../../docs/architecture/RUNTIME_ARCHITECTURE.md)。

## 4. 数据模型、准入合同与运行时机制

### 4.1 持久化 Schema（`conf/migrations/sqlite/`）

Swarm 元数据与看板记录持久化于产品库（由 `talos-store` 唯一拥有；成员的 Turn 原始消息、检查点与工具产物仍归各自 Worker 的 `WorkerExecutionStore`）：

1. **`swarms`**
   - 主键：`swarm_id TEXT PRIMARY KEY`
   - 核心字段：`user_id`, `coordinator_session_id`, `execution_node_id`, `client_request_id`（`UNIQUE(coordinator_session_id, client_request_id)` 保证启动幂等）, `title`, `objective`, `success_criteria_json`, `plan_preview_json`, `plan_confirmed INTEGER NOT NULL DEFAULT 0`, `status`（`PendingConfirmation | Active | Completed | Cancelled | Failed`）, `max_concurrency`, `budget_json`, `latest_seq`, `coordinator_last_read_seq`, `coordinator_wakeup_pending INTEGER NOT NULL DEFAULT 0`, `created_at`, `closed_at`。
2. **`swarm_members`**
   - 主键：`(swarm_id, member_name)`；唯一索引：`UNIQUE(session_id)`
   - 核心字段：`role`（`worker | verifier | integrator`）, `agent_id`（引用的 Agent 标识）, `session_id`（分配的独立执行 Session）, `model_selection_json`, `workspace_mode`（`inherit | worktree`）, `worktree_checkout_root`, `worktree_base_rev`, `landed_rev`, `owned_paths_json`, `exclusions_json`, `dependencies_json`, `dod`, `checks_json`, `activity_state`（`working | waiting | paused_approval | paused_quota | paused_auth | removed`）, `pause_reason`, `last_read_seq`, `last_post_seq`, `active_turn_id`, `created_at`, `removed_at`。
3. **`swarm_board_posts`**
   - 主键：`(swarm_id, seq)`（`seq` 从 `1` 严格单调递增，禁止 `UPDATE` / `DELETE`）
   - 核心字段：`sender`（`coordinator`、`monitor` 或 `member_name`）, `recipients_json`（支持单个 `@name`、角色组 `@verifier` / `@worker`、`@all`）, `kind`（`brief | update | question | handoff | review | landing | monitor | summary | cancel`）, `outcome`（可选：`done | approved | changes_requested | blocked | stalled | failed`）, `reply_to_seq`, `body`, `evidence_json`, `created_at`。
4. **`swarm_team_presets`**
   - 主键：`preset_id TEXT PRIMARY KEY`（同用户下 `name` 唯一）
   - 核心字段：`user_id`, `name`, `description`, `members_json`（仅存成员名、角色、`agent_id` 与默认工作区模式，不存密钥或静态权限快照），`created_at`, `updated_at`。
5. **`sessions` 表扩展（`talos-store`）**：
   - `session_kind` 保持现有 `SessionKind::Standard`（遵守既有 `CHECK (session_kind IN ('standard', 'talo'))` 约束，不修改 `SessionKind` 枚举），通过扩展 `sessions` 的树身份列（例如 `swarm_id TEXT NULL`、`swarm_member_name TEXT NULL` 或等价非 Primary 标记）持久化 `SessionTreeIdentity::Swarm { swarm_id, coordinator_session_id, member_name }`；
   - 更新 `DatabaseSessionStore` 的 `parse_session_record`、`insert_session_with_fork_boundary` 与 `SessionTreeScope::Primary` 查询过滤条件，保证 Swarm 成员 Session **不会混入用户主会话列表**；
   - 删除规则：`TalosService::delete_session` 尝试删除带有 `Active` Swarm 的 `coordinator_session_id` 或尚未 `removed` 的 Swarm 成员会话时，返回 `ErrorCode::ActiveTurnRunning` / `ErrorCode::Conflict` 并要求先取消/收口 Swarm。

### 4.2 独立执行会话准入合同

当前 `talos-agent` 的 `Harness`（`crates/agent/harness/src/harness/context.rs`）强制要求带 `conversation_session_id` 的 Personal Agent 只能运行其固定私聊或 `SessionTreeIdentity::Subagent`，且 `resolve_context`（`context.rs:133-145`）会拒绝带 `project_id` 或 `working_directory` 的 Personal Agent 会话。Swarm 引入新的树身份变体并精准放开接缝：

```rust
SessionTreeIdentity::Swarm {
    swarm_id: String,
    coordinator_session_id: String,
    member_name: String,
}
```

- **身份、目录与权限校验**：
  - `SwarmService::add_member` 通过 `SessionService` 创建 `SessionKind::Standard`、树身份为 `SessionTreeIdentity::Swarm { .. }` 的独立执行会话，其 `working_directory` 绑定到项目目录或成员专属 worktree；
  - `Harness` 在 `context.rs` 中识别 `SessionTreeIdentity::Swarm`（与 `Subagent` 同级）：要求目标 Agent `definition.enabled == true` 且归属同一 `user_id`，**豁免 `conversation_session_id == session.session_id` 的固定私聊等值检查，同时豁免 `resolve_context` 中 Personal Agent 禁止绑定 `project_id` / `working_directory` 的限制**，保留原有执行门闩、Sandbox 权限策略与审批边界；
  - 若成员引用了 Personal Agent，其 `workspace_scope` 仅用于读取该 Agent 的私有身份文档（如 `IDENTITY.md`）；成员实际操作的项目源码或 worktree 由授权注入的 `working_directory` 决定。Swarm 成员身份不授予源会话全量历史、其他 Swarm、或 Agent 固定私聊的读取权。
- **Worktree 与跨库授权**：
  - `crates/agent/provider-kernel/src/execution.rs` 显式匹配 `SessionTreeIdentity::Swarm`，解析到成员自身的 `&turn.context.session.session_id`（而非 `coordinator_session_id`）作为工作区所有者；
  - `WorkerWorktreeService::prepare_admission`（`crates/app/talos-worker/src/workspace/fs/worktree_service.rs`）中，`Subagent` 折叠到 `tree_root_session_id` 共享 worktree；而 `SessionTreeIdentity::Swarm` **按各自成员的 `session_id` 独立认领和持有 `worktree_bindings`**；
  - `ResourceAccessService`（`crates/orchestration/service/src/access/service.rs`）在 `load_session`（针对 `SubmitTurnInput::UserActionResponse`）与 `load_history_session` 中放行属于当前用户 `coordinator_session_id` 管辖的 `SessionTreeIdentity::Swarm` 会话，使审批解决与查看成员执行历史无需退出 Swarm。

### 4.3 事件驱动唤醒、状态迁移与护栏

```text
  [add_member + brief] ──> working ──(Turn 结束)──> waiting (0 token 休眠)
                             │  ▲                     │
       (审批/配额/鉴权失败)  │  │(显式触发)          │ (新帖 @mention 命中
                             ▼  │                     │  或用户直发消息)
                           paused ────────────────────┘
                             │
                (landed 后 kill / 停止)
                             ▼
                          removed (终态，不可复活)
```

1. **零轮询事件唤醒与状态观察挂钩**：
   - `waiting` 成员绝不发起定时轮询或后台模型请求。
   - `SwarmService` 直接挂钩 `TurnService::finish_turn`（`crates/orchestration/service/src/turn/service/completion.rs`）与 `submit_user_action` 恢复边界，确保成员 Turn 终态、审批挂起（`WaitingForInput` → `paused_approval`）、审批恢复（`RespondUserAction` → `working`）与失败码持久化同步更新 `swarm_members.activity_state`（不依赖易丢/滞后的内存广播）。
   - 仅当以下事件提交入库后，由 `SwarmService` 触发目标成员 `submit_turn`：
     - `add_member` 携带初始 Brief；
     - 新建 `swarm_board_posts` 的 `recipients` 命中处于 `waiting` 的成员（纯 `update` 进度贴不自动唤醒未点名成员；由 `monitor` 发出的帖子**绝不自动唤醒** `paused_quota` / `paused_auth` 成员）；
     - 用户通过 `swarm/message_member` 直发消息（若目标成员处于 `working` 则通过 `admit_running_input` 注入，若处于 `waiting` / `paused_quota` 则触发新 Turn 唤醒；若处于 `paused_approval` 则提示先完成 `RespondUserAction`）。
   - **Coordinator 合并唤醒（Coalescing）**：Coordinator 运行在源 `coordinator_session_id` 上。当成员发帖触发 `done | blocked | failed | changes_requested` 或 `@coordinator` 时，若源会话当前空闲则立即唤醒并注入 `(coordinator_last_read_seq..=latest_seq]`；若源会话正忙（`ActiveTurnRunning`，例如用户正在对话或上一个汇总 Turn 未结束），置位 `swarms.coordinator_wakeup_pending = 1`，待当前 Turn 结算时再合并拉起一轮，绝不因 `ActiveTurnRunning` 丢唤醒。
   - 唤醒时只增量注入 `(last_read_seq..=latest_seq]` 未读板帖；严格遵守 `RUNTIME_ARCHITECTURE.md` 规定，单条及累计注入超过 10K tokens 硬上限时按游标截断并提示成员调用 `board_read` 分页续读。
2. **并发与预算控制**：
   - 新增成员或唤醒成员前原子检查当前 `working` 数量 `< max_concurrency`（默认 `4`，可配置）；超出并发上限的唤醒请求进入就绪队列，待任一 `working` 成员转入 `waiting` / `paused_*` / `removed` 后按 FIFO 唤醒。
   - 每次唤醒受单成员单 Turn 轮次上限（在 `AgentKernelConfig` 新增可选 `max_rounds` 或复用配置上限）与 Swarm 总 Token/费用预算约束；触发上限以 `ErrorCode::SessionBudgetExceeded` 停止继续派发并保留已完成工作。
3. **Quota / Auth 暂停与显式恢复**：
   - 成员 Turn 因 `ErrorCode::UsageLimitExceeded`（或上游配额耗尽）失败时转入 `paused_quota`；因 `ErrorCode::Unauthenticated` 失败时转入 `paused_auth`。两种暂停态均向看板发一条结构化 `blocked` 帖子（只报一次，**禁止自动重试、禁止配额刷新或后台恢复后自动唤醒**）。
   - 仅当外部出现显式恢复触发——① 非 Monitor 的新板帖显式 `@member`、② 对 `paused_quota` 成员执行模型切换、③ 用户向该成员直发消息（或重新认证后显式触发恢复）——才解除暂停态并恢复执行。
4. **`waiting` 状态切换模型**：
   - 允许用户或 Coordinator 对处于 `waiting` 或 `paused_quota` 的成员切换 `ModelSelection`（既支持 Coordinator 工具也支持 `swarm/member/model` RPC）：更新该成员 `SessionRecord.conf.model_selection`，**保留其已有会话历史与 Brief**；若成员处于 `working`，拒绝并返回 `ErrorCode::ActiveTurnRunning`。
5. **Stall Monitor（系统级静默僵局检测）**：
   - Monitor 不是 `swarm_members` 里的独立 LLM 会话，而是 `SwarmService` 内置的 0-token 状态机检测器（在板帖中以 `sender = "monitor"` 发帖）。
   - 在事件检查点（成员转入 `waiting` / `paused_*` 后）：若 Swarm 仍为 `Active`、**不存在任何 `working` 成员**、且仍存在未答复的 `question` / `changes_requested` / 待审批或未收口工作，经过短防抖窗口确认无新板帖后，由 Monitor 追加一条 `kind = monitor, outcome = stalled` 帖子，点名当前能解堵的一方（如某待审批操作、某 `paused_quota` 成员或 Coordinator）。每个静默周期仅发一帖，且 Monitor 帖子不自动唤醒 `paused_*` 成员。
6. **审批聚合与可中止性**：
   - 成员触发需审批的工具调用时，`activity_state` 同步投影为 `paused_approval`；Swarm 面板统计所有 `paused_approval` 成员数并提供跳转入口，用户调用现有 `RespondUserAction` 后切回 `working`。
   - 取消单个成员或整个 Swarm 时，调用 `TurnService::interrupt_canonical_turn` 等待清理确认（若返回 `RunCleanupUnconfirmed` 则如实暴露），保留全部已提交历史、看板记录与 worktree 现场，**绝不静默回滚**。

### 4.4 Worktree 隔离、集成落地与 `land-before-remove`

1. **Workspace 默认策略与写冲突防线**：
   - 只读调研、Verifier 检查成员默认 `workspace_mode = inherit`（共享只读视角，节省磁盘与构建缓存）。
   - 修改代码的并发写成员默认 `workspace_mode = worktree`：在首个 Turn 启动前，由 `WorkerWorktreeService` 从 `worktree_base_rev` 创建独立 Git worktree；Coordinator 在 Brief 中显式声明 `owned_paths` 与 `exclusions`，若检测到同阶段活跃写成员的路径前缀重叠，强制拒绝并行或串行化。
2. **唯一集成人与可归因 Landing（保留用户无关改动）**：
   - 不允许多个写成员竞态合入主分支。集成动作由 Coordinator（或显式指定的 `@integrator`）调用 `swarm(action: "land", member: ...)` 触发，底层通过 `WorktreeCommand::Land` 在 `WorkerWorktreeService::execution_guard()`（底层获取 `WorkerExecutionStore::lock_worktree_mutations` 文件锁）保护下执行：
     - **前置脏检查**：若目标主 checkout 存在与该成员改动冲突的**用户未提交修改**，或成员自身 worktree 仍有未提交脏文件，直接以 `ErrorCode::Conflict` 明确报错并保持双方现场原样，绝不覆盖或丢失用户无关改动；
     - **独立集成分支或安全合入**：在干净/无冲突前提下合入指定 `target_rev`（推荐默认合入 Swarm 集成分支或干净工作区），并自动向看板追加一条 `kind = landing` 证据帖，记录：`author_member`、`source_rev`、`target_rev`、以及 `git diff --numstat` 摘要（修改文件数、增删行数）。
   - `WorkerWorktreeService::authorize` 对 `SessionTreeIdentity::Swarm` 放行由 Coordinator/Integrator 发起的授权 `Land` 操作，但若存在同工作区活跃 Turn 冲突时按互斥锁串行排队。
3. **`land-before-remove` 保护**：
   - 扩展 `WorktreeCommand::Remove`（增加 `target_rev` 基准与 `force_discard` 开关，默认 `false`）。执行 `swarm(action: "kill", member: ...)` 前，`WorkerWorktreeService` 检查该成员独立 worktree 是否存在未合入 `target_rev` 的 commit 或未提交脏改动；若存在未集成工作且 `force_discard == false`，返回 `ErrorCode::Conflict` 并阻止移除。

### 4.5 工具面、API 契约与崩溃恢复

1. **执行侧工具（`SwarmControl`）**：
   - **仅 Coordinator 可用**：`swarm` 工具，支持动作：
     - `plan_preview`（记录目标、成功标准、计划拆分、并发上限与消耗警告并进入等待用户确认态）；
     - `add`（仅当 `plan_confirmed == true` 时可用；支持单个具名成员或 `count` 批量池如 `@fix-1..@fix-4`，带 `role`、`agent_id`、`model`、`workspace_mode`、`owned_paths`、`exclusions`、`dependencies`、`dod`、`checks`、`brief`）；
     - `status`（读取 Roster 与待审批/未落地汇总）；
     - `model`（为 `waiting` / `paused_quota` 成员切换模型）；
     - `land`（归并指定成员 worktree 并记录 diff 证据）；
     - `kill`（校验 `land-before-remove` 后永久终止成员）；
     - `complete`（收口 Swarm：结构化输出已验证完成项、**失败检查、跳过检查、未解决阻塞**与实测消耗；若无必跑检查记录则拒绝无证据“全通过”宣称，允许显式带失败/未决项收口）。
   - **全员可用（Coordinator + Member）**：
     - `board_post`（`recipients`, `kind`, `outcome?`, `reply_to_seq?`, `body`, `evidence?`）；
     - `board_read`（`after_seq?`, `before_seq?`, `limit`, `sender?`, `recipient?`，支持正逆序分页与过滤）。
2. **产品 / 网关 API（`talos-app-protocol`）**：
   - `swarm/start`、`swarm/confirm`（用户确认开跑）、`swarm/get`、`swarm/board/list`（支持 `after_seq` / `before_seq` / `sender` / `recipient`）、`swarm/message_member`、`swarm/member/model`（直切 `waiting`/`paused_quota` 成员模型）、`swarm/cancel`（支持取消单个成员或整个 Swarm）、`swarm/preset/list|save|delete`；
   - 订阅沿用源 Session 与成员 Session 既有 Timeline 流，不另造第二套传输协议。
3. **进程重启与断线恢复**：
   - 宿主机/服务重启时，扫描 `swarms` 中 `status IN ('PendingConfirmation', 'Active')` 的实例：对照每个非 `removed` 成员的 `session_id` 与 `TurnService` / `WorkerExecutionStore` 的已提交事实——已终态 Turn 将成员恢复为 `waiting`（或按失败码标为 `paused_quota` / `paused_auth`），仍在运行中的 Turn 重新挂接观察流，**绝不重跑已提交或已完成的 Turn**。
   - 客户端断线重连后，以最后收到的 `seq` 调用 `swarm/board/list` 增量补读即可对齐全部协作历史。

## 5. 分阶段实施计划与验收矩阵

### 5.1 交付里程碑（Phase 1 – Phase 3）

1. **Phase 1 · 底层准入、Store 与 Worktree 落地闭环**：
   - `SessionTreeIdentity::Swarm` 枚举（含 `agent-pb` / `agent-protocol` 编解码）、`Harness` 准入与目录豁免、`provider-kernel` worktree 解析与 `ResourceAccessService` 授权；
   - `WorkerWorktreeService` 独立 worktree 认领、`WorktreeCommand::Land` 与 `land-before-remove` 测试；
   - `conf/migrations/sqlite/` 新增 migration（4 张 Swarm 表 + `sessions` 树身份扩展）与 `SwarmStore` 单测。
2. **Phase 2 · `SwarmService` 核心调度与 Kernel 工具闭环**：
   - `SwarmService` 启动确认门闩、看板原子序号、0-token `@mention` 唤醒、Coordinator 合并唤醒、并发队列、预算/轮次上限、Quota/Auth 暂停恢复、`waiting` 切模型、Stall Monitor 与审批计数；
   - `talos-tools` 新增 `SwarmControl` 工具组及按角色过滤注入（`talos-base` / `talos-worker`）；
   - 确定性集成测试：多包并行修改 + 依赖交接 + 独立 Verifier 发现注入缺陷退回修复重验 + 取消保留现场 + 同机零云端请求验证。
3. **Phase 3 · 协议、SDK、TUI 交互与端到端验收**：
   - `talos-app-protocol` 更新与 `just gen-app-protocol` 产物提交，补齐 `talos-gateway`、`talos-app-server`、`talos-sdk` / `sdk-embedded` 透传；
   - TUI `/swarm` 启动前确认、Swarm 卡片、Roster/Board 分页过滤与 Follow、成员直发消息、模型切换与审批跳转处理；
   - 补齐 `talos-e2e` 场景覆盖并完成前后端检查。
4. **后续演进（明确不计入一期）**：
   - Worker 本地受权 MCP Server（兼容 `AcpProvider` 成员）；
   - 固定团队异步委托（独立 `@主Agent` 协调 Session + 回传摘要）；
   - 跨机验证交接（如提交固定 commit 交远端 Worker 跑平台验收）；
   - 看板离线时间轴回放（Replay）与可视化提及图（Mention Graph）。

### 5.2 对应 `#279` 的验收矩阵

| #279 验收条目 | 本方案落地锚点 |
| --- | --- |
| `/swarm` 扇出前展示目标、成功标准、计划分工、并发上限与消耗警告 | `swarm(plan_preview)` + `PendingConfirmation` 门闩 + `swarm/confirm` |
| 具名成员收到含路径/排除/依赖/DoD/检查的公开 Brief，至少 2 成员并发 | `swarm(add)` 自动落第一条 `brief` 帖 + `max_concurrency >= 2` 并发 `Turn` |
| 依赖工作等待前置完成；紧耦合任务说明而不强行并行 | 阶段性 `@mention` 唤醒与 Coordinator 规划策略 |
| 看板只追加、单调序号、不可编删、支持成员/组/全员寻址与引帖 | `swarm_board_posts` 主键 `(swarm_id, seq)` 无更新/删除接口 |
| 等待成员 0 token 休眠，仅被点名或用户直发唤醒，无轮询流量 | `waiting` 态无定时器；仅入库事件驱动唤醒 |
| 全员静默且仍有未完成工作时 Monitor 发帖点名解堵 | 事件驱动检查点 + `sender = "monitor", kind = monitor, outcome = stalled` |
| Roster 展示成员状态/最后发帖/模型；Board 支持数十帖后分页/过滤/Follow | `swarm/get` + `swarm/board/list` 正逆序游标分页与过滤参数 |
| 并发写不冲突且保留用户无关改动 | 写成员默认 `worktree` 隔离 + `owned_paths` 重叠检查 + `Land` 前置脏检查 |
| 持未集成改动成员禁止移除；落地记录作者、目标版本与 diff 摘要 | `land-before-remove` 返回 `Conflict` + `WorktreeCommand::Land` 写 `landing` 帖 |
| 独立 Verifier 发现注入缺陷、退回责任成员修复并复验集成结果 | Verifier `@author` 发 `changes_requested` 帖唤醒修复并复验 |
| Quota 耗尽单次报错暂停，不自动重试，仅显式触发恢复 | `paused_quota` 状态机 + 三类显式触发条件（Monitor 不触发恢复） |
| 工具审批阻塞可见，可在 Swarm 内跳转解决而不关闭 Swarm | `paused_approval` 聚合计数 + `ResourceAccessService` 放行 + `RespondUserAction` |
| 用户直发消息仅达目标成员且不进看板；范围变更经 Coordinator 下达 | `swarm/message_member` 绕过看板直投成员 Session |
| 停单成员、停整个 Swarm、触达预算上限均保留现场并显式汇报 | 中断清理 + 禁静默回滚 + `SessionBudgetExceeded` |
| 最终报告区分已验证/失败/跳过/未决项，附检查名与实测消耗 | `swarm(complete)` 结构化总结与实测 metrics 汇总 |

## 6. 开工前待维护者确认的边界

1. **一期 Provider 范围**：先仅支持 Kernel Provider（不改 `AgentProvider` trait、一期最简闭环），还是同步在 Worker 内置本地 MCP Server 兼容 ACP？
2. **默认并发与 Verifier 比例**：建议默认 `max_concurrency = 4`、Verifier 建议比例 `1 : 2..4`（可配置），是否确认？
3. **写成员 Worktree 默认策略**：建议只要角色涉及修改代码即默认独立 `worktree`（只读/Verifier 默认 `inherit`），还是仍保持全部默认共享 checkout、仅冲突时开 worktree？
4. **`land-before-remove` 强删逃生口**：当成员确实产出废稿无需合入时，是否允许用户在 UI/CLI 显式二次确认 `force_discard = true` 后丢弃其 worktree？
5. **TUI 与 Web/Desktop 交付顺序**：一期是否先闭合 TUI + `app-protocol` + Rust/TS SDK，Web/Desktop 面板视图紧随其后？
