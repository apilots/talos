# Swarm：基于 Subagent 树与共享看板的多 Agent 并行协作

状态：详细设计草案（模块化极简复用版，待维护者审批实施）。
需求归属：[apilots/talos#279](https://github.com/apilots/talos/issues/279)。
基线：`main` `b863d20c`。

## 1. 定位与核心工程原则

`/swarm <任务>` 将当前对话切换为协调者（Coordinator），在共享的只追加看板（Board）上拆分并派发具名成员（Named Member），并发执行独立会话与可选隔离 worktree，并通过 `@mention` 事件驱动唤醒与独立 Verifier 验证，最终集成汇报。

Swarm 聚焦**同一任务内的横向并行吞吐与可审计协同**，与普通 `Subagent`（单点树状外包）、[#278 Orchestrator](https://github.com/apilots/talos/issues/278)（单执行流内模型切换）、[#280 Boost](https://github.com/apilots/talos/issues/280)（紧耦合挑战循环）及 [#292](https://github.com/apilots/talos/issues/292)（独立会话间的只读/直发工具）正交且可组合。

为保证长期可维护性、极小侵入面与零重复造轮子，本方案坚持四条原则：

1. **所有权复用 Subagent 树，通信走共享 Board。** Swarm 成员即深度为 1 的 `SessionTreeIdentity::Subagent`（路径规范化为 `/root/swarm_<id>_<sanitized_member>`，仅用 `[a-z0-9_]` 满足 `AgentPath` 校验与 `build_agent_tree` 连续父节点要求，原始展示名 `@api-tests` 存 `swarm_members.member_name`），**零改动** `sessions` 表、`SessionTreeIdentity` 枚举、`agent-pb` 树编解码和 `Harness` 个人私聊准入；Graph / Overview 仅作前端只读投影，后端不造图引擎。
2. **事件驱动 = 边缘唤醒 + 水平对账，不造复杂调度状态机。** 复用仓库既有 `talos-guard-task`（`GuardTaskHandle::wake()` 底层基于 `tokio::sync::watch` 自动合并并发唤醒）与幂等 SQLite 对账循环，0 模型轮询、0 锁重入、天然支持崩溃自愈。
3. **独立目录、小文件模块化、窄接口接入。** 新增代码全部隔离在独立 `swarm/` 目录和模块，单文件控制在 150–350 行（远低于仓库 500 行目标 / 800 行红线）；既有核心代码只保留 6 处极窄接入点。
4. **一期夯实通用底座，二期无痛复用至 Personal Agent。** 一期成员沿用当前会话 `agent_id`，按各自 `name / role / model_selection / worktree` 区分；二期仅需放开成员 `agent_id` 委派，固定 Personal Agent 团队即可直接复用整套 Board 与调度基础设施。

## 2. 产品流程与三个核心概念

![业务流程：启动确认、Subagent 派生、看板唤醒与集成收口](assets/swarm-product-flow.svg)

**设计边界（#322 修复目标）**：一期限定一个 Worker，不限定部署方式。内嵌和独立 Worker 运行同一个 Swarm 模块；Server 仅鉴权、定位执行节点及转发。下文提到产品层持有 `SwarmService` 的内容是迁移前实现，不是验收目标。本次不迁移既有 TurnService，也不支持同一 Swarm 跨 Worker。

一期只保留 **3 个核心概念**（不造刚性 `Task` DAG 状态机，一期暂不建 `TeamPreset` 表）：

| 对象 | 含义与边界 |
| --- | --- |
| `Swarm` | 一次 `/swarm` 协作实例，绑定源 `coordinator_session_id`、目标、成功标准、确认门闩、并发上限与预算。协调者只做拆解、裁决、集成与汇报，不做具体开发，始终保持对用户的响应性。 |
| `Member` | 稳定具名成员（如 `@parser`、`@api-tests`、`@verifier`、`@fix-1`），1:1 绑定一个 Subagent `session_id`，可独立指定 `model_selection` 与 `workspace_mode`（`inherit` 或 `worktree`）。 |
| `Board` | 只追加、单调递增序号（`seq`）、可分页的共享消息流。全员可见、无成员间私信；支持 `@member` / `@role` / `@all` 寻址、`reply_to_seq` 引帖与结构化状态标记。 |

### 端到端交互契约

1. **启动前确认门闩**：用户输入 `/swarm <task>` 创建 `PendingConfirmation` 实例（普通文本不自动触发）。实质扇出前，Coordinator 必须调用 `swarm(plan_preview)` 持久化并展示目标、成功标准、计划分工（含每名成员拟拥有路径与排除范围）、`max_concurrency` 及消耗警告；紧耦合任务直接说明不强行并行。未确认（`plan_confirmed = 0`）前任何 `swarm(add)` 均以 `ErrorCode::Conflict` 拒绝，须经用户确认（`swarm/confirm`）后方可开跑。
2. **公开 Brief 与独立验证**：每名成员都在看板收到公开 Brief（`owned_paths`、`exclusions`、前置依赖、DoD、必跑检查）。默认建议每 2–4 名写成员配置 1 名独立 Verifier（可配置），发现缺陷通过 `@author` 直接退回责任成员修复并复验集成结果。
3. **双通道干预与面板观测**：主对话向 Coordinator 下达范围调整、停止或查看状态，源对话只显示紧凑的 Swarm 卡片（复用 `SystemNoticeContent`）；用户也可通过面板向单个成员直发消息（仅达目标 Subagent Session，**不进看板**）。Roster 显示状态/末帖/模型；Board 支持分页（`after_seq` / `before_seq`）、跳首尾、原地展开、按作者/接收人过滤与 Follow；待审批在面板聚合计数并支持直接跳转解决（`RespondUserAction`）。
4. **证据化收口**：最终报告严格区分已验证完成、失败检查、跳过检查与未决阻塞，并引用实跑检查名称、计数与实测消耗。

## 3. 执行所有权与接线（#322）

| 层 | 持有与负责 | 不负责 |
| --- | --- | --- |
| Server / Gateway | 用户鉴权、Session 所属 Worker 解析、已注册 Worker 路由、对客户端返回 DTO / Timeline 投影 | 编排、预算、看板写入、唤醒、重试或取消决策 |
| 执行 Worker | 同一个 Swarm 模块、Worker 本地持久状态、成员 Turn、看板、事件驱动恢复、取消确认 | 改变 Session 绑定、跨机拉起成员、依赖完整主会话历史 |
| Harness | 现有 Turn 执行与 Tools 入口；Tools 调用本 Worker 模块 | Provider 自己实现 Swarm 协议、向 Server 发 Swarm 工具调用 |

1. **入口走两种传输，执行只走一份代码。** 内嵌走进程内直调；独立 Worker 走既有经过授权的 Worker 控制通道。没连上或不支持即显式失败，不降级到 Server 或另一 Worker。Swarm 尚未发布，按 ID 操作也应携带 `coordinator_session_id`，无需新建 Server 索引：Server 对该 Session 鉴权，再按其持久绑定选 Worker；Worker 必须对照本地记录验证 `swarm_id` 与该 Session、用户一致。不要通过 ID 猜节点、枚举 Workers 或回落到内嵌 Worker。
2. **复用普通 Session / Turn 能力。** 把建成员 Session、Turn 提交与停止、原有用户审批、工作区隔离和 Timeline 写入收为窄接口。临时由现有 Session / Turn 组件提供基础操作，不能把拆任务、消息唤醒或结算再回调给 Server；独立 Worker 的普通元数据访问必须绑定该 Session 的所有权。
3. **验收部署形态，不只验收调用成功。** 内嵌退出云端依赖后仍能执行；独立 Worker 测试应启动无内嵌 Worker 的 Server 并走真实的注册/转发链路。两种形态均校验开始与确认、成员事件唤醒、看板、审批或取消、重连后不重复启动，且状态落在拥有该 Swarm 的 Worker。拿另一个 Worker 或其他用户请求同一 Swarm 时拒绝，不隐式切换。

![架构拓扑：内嵌与独立 Worker 的 Swarm 执行边界](assets/swarm-worker-topology.svg)

### 接口与失败边界

- **Server → Worker：** 请求先解析成已鉴权的协调 Session 绑定，再通过进程内入口或现有注册连接发送同一条管理指令。客户端不传可覆盖路由的 Worker ID。独立部署下，连接失效就返回显式的不可用；读操作也不从旧的产品数据库读出过时的看板。
- **Worker 内：** Harness 的 Swarm 工具直接调用 Worker 模块。模块持有写事务、成员名册、对账游标及停止状态；读取本机执行日志处理完成、失败和等待审批。用户提交审批仍走现有 Turn 授权，Swarm 只消费结果或状态事件，不批准动作。
- **已有产品接口：** 若创建成员时还要登记产品侧 Session，则只复用父子会话登记与普通 Turn 入口，不引入通用的 Worker 到 Server 写接口。绑定从授权的父 Session 派生，拒绝跨用户、跨 Workspace、跨 Worker。不得在持有产品 Session/Turn 锁的情况下等待 Worker 再回调同一把锁。
- **重试验收：** 命令投递成功不等于 Turn 已被接收。对账时以稳定的成员标识和消息游标确认是否已准入，不能把断连或响应丢失视为未执行；同一启动请求、同一成员唤醒只产生一次执行。看板与执行保存在 Worker，Server 的投影丢失只重试投影，不重跑成员。

### 迁移前布局（供核对现有调用点）

### 3.1 新增独立模块（高内聚、单一职责小文件）

| 模块路径 | 职责边界 |
| --- | --- |
| `conf/migrations/sqlite/<ts>_swarm.sql` | 仅新增 `swarms`、`swarm_members`、`swarm_board_posts` 3 张表，不动 `sessions` 表。 |
| `talos-rs/crates/orchestration/store/src/swarm/` | `mod.rs`、`types.rs`、`store.rs`：纯 SQLite CRUD 与板序号原子分配，无业务决策。 |
| `talos-rs/crates/orchestration/service/src/swarm/` | 拆分为 `service.rs`（对外操作与校验）、`reconciler.rs`（实现 `GuardTask` 的幂等对账与 Monitor）、`settlement.rs`（Turn 结算/审批回调状态落库）、`facade.rs`（仿 `automation/goal_loop/facade.rs`）。 |
| `talos-rs/crates/action/tools/src/swarm_control.rs` + `src/tools/swarm.rs` | 仿 `automation_control.rs` + `tools/automation.rs`：定义 `SwarmControl` trait 与 `swarm` / `board_post` / `board_read` 工具。 |
| `talos-rs/crates/app/talos-base/src/application_swarm_control.rs` | 仿 `application_automation_control.rs`，薄适配器 `ApplicationSwarmControl` 仅转发给 `TalosService`。 |
| `talos-rs/crates/app/talos-worker/src/workspace/fs/worktree_land.rs` | 独立文件承载 `Land`（前置脏检查 + 归并 + diff 统计）与 `land-before-remove` 校验，不膨胀 `worktree_service.rs`。 |
| `talos-rs/apps/tui/src/swarm/` | 独立目录承载 `/swarm` 启动确认卡、Swarm 摘要卡及 Roster/Board/Approval 面板。 |

### 3.2 零改动区与 6 处最小 API 接入点

- **零改动区**：`SessionTreeIdentity`、`sessions` 表、`agent-pb` 树编码、`talos-agent`（`Harness` 准入与个人私聊规则）、`tools/subagent.rs`、`SubagentService` 树逻辑。
- **6 处最小接入点**：
  1. `talos-service/src/service/facade.rs` & `session_deletion.rs`：引入 `#[path = "../swarm/facade.rs"] mod swarm_api;` 并持有 `swarm: Arc<SwarmService>`；仿 `install_session_automation` 在 `TalosApplicationRuntime` 显式挂载/优雅关闭 `GuardTasks`（纯管理 `build_product_runtime` 不启动后台任务）；`delete_session` 检查存在 `Active` / `PendingConfirmation` Swarm（即使成员处于 `waiting` / `paused_*`）时以 `ErrorCode::Conflict` 阻止误删孤儿现场。
  2. `talos-service/src/turn/service/completion.rs` & `user_action_resume.rs`：在 `finish_turn` 外层（独立于 `automation` 分支之外）加一行 `swarm.on_turn_settled(...)` 处理终态及 `WaitingForInput`；在 `submit_user_action` 恢复处回调 `swarm.on_user_action_resumed(...)` 将 `paused_approval` 置回 `working`。
  3. `talos-service/src/access/service.rs`：保持 `load_session` 对普通写操作的严格限制不变；仿 `load_history_session` 新增专用 `load_swarm_member_session` 校验（归属同一 `user_id` 且为 Swarm 成员会话），仅供 `submit_turn_input(UserActionResponse)`、`swarm/message_member` 与 `swarm/member/model` 使用。
  4. `talos-worker/src/workspace/fs/worktree_service.rs`、`session/worktree.rs` & `provider-kernel/src/execution.rs`：
     - `prepare_admission`、`provider-kernel` 与 `SessionService::resolve_working_directory` 统一按**“子 `session_id` 有独立 `worktree_bindings` 则优先用，缺失再回退 `tree_root_session_id`”**解析（普通 Subagent 与 `inherit` 成员 100% 向后兼容）；
     - `WorkerWorktreeService::authorize` 对受权 Swarm `Land` / `Remove` 放行，仅校验目标工作区或对应成员路径无活跃互斥写 Turn；`WorktreeCommand::Remove` 成功删库后同步清理对应 `worktree_bindings` 记录。
  5. `talos-worker/src/runtime.rs` / `resource_binding.rs` / `resource_tools.rs` & `talos-base/src/application_runtime.rs`：在 `TalosWorkerResources` 与本地资源装配注入 `SwarmControl`；由 `ResourceBindings` / `ResourceTools`（实现 `ToolPromptProvider` 与 `ToolDefinitionProvider`）按当前会话在 Swarm 中的角色过滤工具（非 Swarm 全隐藏；Member 仅见 `board_post` / `board_read`；Coordinator 全可见）。
  6. `talos-app-protocol` / `talos-gateway` / `talos-app-server` / `talos-sdk` / `talos-tui`：透传窄 RPC（改后 `just gen-app-protocol`），源对话复用 `SystemNoticeContent::SwarmCard`（仿 `GitPlacement`）。

迁移前本机 TUI / Desktop 进程内的 `talos-service` 与 `TalosWorker` 共享进程，但这不等于 Worker 持有 Swarm。此次修复必须把 `SwarmControl` 接到 Worker 本地模块；独立部署的管理请求走现有已注册 Worker 通道。Server 不回调 Swarm 结算逻辑，Worker 按本地执行事件对账；通知投影可失败重试，不把已执行的成员 Turn 重跑。

## 4. 事件驱动机制（不造轮子、无复杂逻辑）

```text
  写入入口 (board_post / add / finish_turn / submit_user_action / confirm / message_member)
        │
        ├─ 1. 仅做原子写 SQLite (不加跨服务大锁，不在回调里直接套娃发起 Turn)
        └─ 2. 调用 guard_task_handle.wake()   ──(tokio::sync::watch 自动合并并发唤醒)──┐
                                                                                        ▼
                                            SwarmReconciler::run() (talos-guard-task, 单线程幂等对账)
```

- **为什么用“边缘唤醒 + 水平对账”**：在 `talos-service` 引入仓库既有 `talos-guard-task`（`GuardTasks` + `GuardTaskHandle::wake()`）与 `sqlx` 事务，无需引入任何新消息总线或复杂回调状态机。并发写入自动合并为一次幂等对账；`run_on_start: true` 天然完成重启后崩溃恢复。
- **为什么 `SwarmService` 不直接调 `SubagentService::spawn`**：`SubagentService` 的对外接口通过 `authorize_caller` 强制要求发起方当前正持有一个 `Running` Turn，且不接收先建 worktree 再启 Turn 的中间钩子。因此 `SwarmService` / `SwarmReconciler` 在完成自身 Swarm 级授权校验后，**直接组合底层 `SessionService::create_subagent_session` →（若为 `worktree` 模式）`SessionService::worktree_updates(Place)` → `TurnService::submit_subagent_turn_owned` / `submit_subagent_message`**，既复用全部 Subagent 持久化与清理底座，又不被其上层限制卡住。
- **`SwarmReconciler::run()` 的线性 5 步逻辑**：
  1. **读取活跃实例**：查 `swarms` 中 `status = 'Active'` 的记录。
  2. **对齐成员活跃态**：对照 `TurnService` 中各非 `removed` 成员的实际运行态——已终态 Turn 同步落为 `waiting`（若失败码为 `UsageLimitExceeded` 标 `paused_quota` 并发一次 `blocked` 板帖；若为 `Unauthenticated` 标 `paused_auth`），审批挂起 `WaitingForInput` 标 `paused_approval`。
  3. **并发限额内按 `@mention` 唤醒成员**：仅针对 `recipients` 命中且当前处于 `waiting` 的成员（纯 `update` 不唤醒；`sender = "monitor"` 绝不唤醒 `paused_quota` / `paused_auth`），在 `working < max_concurrency`（默认 `4`，且受限于 `subagent_admission.max_active_turns` 默认 `20` 扣除其他活跃 Subagent 占用）约束下按 FIFO 调 `TurnService::submit_subagent_turn_owned` 增量注入 `(last_read_seq..=latest_seq]`；单次注入严格遵守 [Runtime 架构](../../docs/architecture/RUNTIME_ARCHITECTURE.md) ≤ 10K tokens 硬上限，超限按游标截断并提示调 `board_read` 分页续读。
  4. **Coordinator 合并唤醒**：当板上有 `done | blocked | failed | changes_requested` 或 `@coordinator` 时置位 `coordinator_wakeup_pending = 1`；若源 Session 空闲则唤醒一轮注入 `(coordinator_last_read_seq..=latest_seq]` 并清标志，若源 Session 正忙（`ActiveTurnRunning`）则保留标志待当前 Turn 结算时合并唤醒，永不丢唤醒。
  5. **Stall Monitor（0-token 防僵局）**：借助 `GuardTaskSpec.interval`（例如 15s/30s 周期保底检测，仅在存在 `Active` Swarm 且无活跃成员时本地查 SQLite，**绝对不调用任何 LLM**），若检测到 `working == 0`、存在未完结交付/未答复 `question` / `changes_requested` / 待审批，且自上次板帖起已过防抖窗口（如 30s），由 `SwarmReconciler` 以 `sender = "monitor"` 追加 1 条 `kind = monitor, outcome = stalled` 帖点名解堵方（每静默周期仅发 1 条）。

### 关键边界规则

- **0-token 空闲**：`waiting` 成员不设任何模型定时唤醒，仅在非 Monitor `board_post` 点名或用户直发消息时唤醒。
- **Quota 暂停与显式恢复**：`paused_quota` 报错一次后禁止自动重试或配额刷新自动唤醒，仅在**非 Monitor 新帖 `@member`、切换模型、或用户直发消息**时恢复。
- **原地切模型**：`waiting` / `paused_quota` 成员可通过 `swarm(model)` 或 `swarm/member/model` 更新 `SessionRecord.conf.model_selection`，保留原会话历史与 Brief；`working` 时拒绝并返回 `ErrorCode::ActiveTurnRunning`。
- **取消保现场**：取消 Swarm 先持久化停止请求并阻止新派发，再结束 Swarm 专属成员的 Turn。若清理未确认，向请求方返回 `RunCleanupUnconfirmed`，由本机 Worker 继续对账；只在成员都停稳后写入终态和取消看板条目。不强行打断根 Session 中可能无关的用户 Turn，不删除历史和 worktree。Token 预算从创建时的协调者用量基线开始计。

## 5. 数据契约、Worktree 隔离与 API 最小集合

### 5.1 三张核心表（`conf/migrations/sqlite/`，零改 `sessions`）

1. **`swarms`**：`swarm_id (PK)`, `user_id`, `coordinator_session_id`, `client_request_id` (`UNIQUE(coordinator_session_id, client_request_id)`), `title`, `objective`, `plan_preview_json`, `plan_confirmed`, `status` (`PendingConfirmation | Active | Completed | Cancelled | Failed`), `max_concurrency`, `budget_json`, `latest_seq`, `coordinator_last_read_seq`, `coordinator_wakeup_pending`, `last_board_at`, `stall_notified_seq`, `created_at`, `closed_at`。
2. **`swarm_members`**：`PK(swarm_id, member_name)`, `session_id (UNIQUE)`（关联既有 Subagent 会话）, `agent_path`（`/root/swarm_<id>_<sanitized>`）, `role` (`worker | verifier | integrator`), `workspace_mode` (`inherit | worktree`), `worktree_checkout_root`, `worktree_base_rev`, `landed_rev`, `owned_paths_json`, `exclusions_json`, `activity_state` (`working | waiting | paused_approval | paused_quota | paused_auth | removed`), `pause_reason`, `pending_turn_id`, `pending_action_id`, `last_read_seq`, `last_post_seq`, `created_at`, `removed_at`。
3. **`swarm_board_posts`**：`PK(swarm_id, seq)`（`seq` 从 1 严格单调递增，禁止更新/删除）, `sender`, `recipients_json`, `kind` (`brief | update | question | handoff | review | landing | monitor | summary | cancel`), `outcome` (`done | approved | changes_requested | blocked | stalled | failed`), `reply_to_seq`, `body`, `evidence_json`, `created_at`。

### 5.2 Worktree 隔离、`Land` 与 `land-before-remove`

- **写隔离**：只读/Verifier 默认 `inherit`（经 `resolve_working_directory` 回退到父会话根目录或 worktree）；写成员默认 `worktree`（先 `create_subagent_session`，再在首个 Turn 前调用 `SessionService::worktree_updates` 为该成员 `session_id` 创建并认领独立 worktree，随后才提交首个 Turn），Coordinator 在 Brief 校验 `owned_paths` 不与活跃写成员重叠。
- **可归因 `Land`（保护用户无关改动）**：唯一集成人（Coordinator 或 `@integrator`）调用 `swarm(land)`，经 `WorktreeCommand::Land` 在 `execution_guard()` 下执行——先检查目标 checkout 是否存在冲突的用户未提交修改以及成员 worktree 是否存在未提交脏文件（有则 `ErrorCode::Conflict` 拒绝并保持原样），安全合入后自动往看板追加 `kind = landing` 证据帖（`author_member`, `source_rev`, `target_rev`, `files_changed`, `insertions`, `deletions`）。
- **`land-before-remove`**：`swarm(kill)` 前由 `WorktreeCommand::Remove` 校验是否存在未合入 `target_rev` 的 commit 或脏改动；存在且未传 `force_discard = true` 时以 `ErrorCode::Conflict` 拒删；删除成功后同步清除该成员 `worktree_bindings`。

### 5.3 工具与网关最小集合

- **执行侧工具（`SwarmControl`）**：
  - Coordinator 专属 `swarm`：`plan_preview`、`add`（`name` / `count`、`role`、`model`、`workspace_mode`、`owned_paths`、`exclusions`、`dependencies`、`dod`、`checks`、`brief`）、`status`、`model`、`land`、`kill`、`complete`（允许显式带失败/跳过/未决项收口，附检查名与消耗证据）。
  - 全员 `board_post`、`board_read`（`after_seq` / `before_seq` / `limit` / `sender` / `recipient`）。
- **`app-protocol` RPC**：`swarm/start`、`swarm/confirm`、`swarm/get`（Roster 直接附带 `paused_approval` 成员的 `pending_turn_id` + `pending_action_id`，支持一键跳转审批，避免 N+1 查询）、`swarm/board/list`、`swarm/message_member`、`swarm/member/model`、`swarm/cancel`（Timeline 沿用既有会话流）。
- **Provider 边界**：一期仅支持 Kernel Provider（ACP 显式报 `ErrorCode::ProviderUnavailable`，不改 `AgentProvider` trait）；二期用 Worker 本地受权 MCP Server 桥接 ACP。

## 6. 分阶段 PR 路线与 `#279` 验收矩阵

### 6.1 三个可独立验收 PR

1. **PR 1 · Worktree 隔离与 Store 底座**：`worktree_service.rs`、`session/worktree.rs` & `provider-kernel` 子 `session_id` 优先解析 + `worktree_land.rs`（`Land` / `land-before-remove` / 删绑定）+ 3 张表 SQLite migration 与 `SwarmStore` 单测。
2. **PR 2 · `SwarmService` 事件驱动核心 + Kernel 工具**：`swarm/` 独立模块（`service.rs` / `reconciler.rs` / `settlement.rs` / `facade.rs`）、`GuardTasks` 挂载、`finish_turn` / `submit_user_action` 回调、专用成员会话授权、`SwarmControl` 工具与按角色过滤、完整确定性集成测试（并发写、依赖唤醒、Verifier 退回重修、Quota 暂停恢复、Monitor、取消保现场、同机 0 云端请求）。
3. **PR 3 · 协议、SDK 与 UI 面板**：`talos-app-protocol`（`just gen-app-protocol`）+ SDK + TUI `/swarm` 与 Web 面板（Overview / Board / Members / Graph 前端投影）+ `talos-e2e` 验收。

### 6.2 对应 `#279` 验收覆盖表

| #279 验收项 | 落地锚点 |
| --- | --- |
| 启动前目标/分工/并发/消耗确认；紧耦合任务不强行并行 | `PendingConfirmation` + `swarm(plan_preview)` + `swarm/confirm` |
| 公开 Brief（路径/排除/依赖/DoD/检查）+ 至少 2 成员并发 | `swarm(add)` 写首条 `brief` 帖 + `max_concurrency >= 2` |
| 看板只追加单调 `seq`、不可编删、成员/组/全员寻址与引帖 | `swarm_board_posts` 主键 `(swarm_id, seq)` 无改删接口 |
| 空闲 0 token、仅点名/直发唤醒、全员静默 Monitor 点名解堵 | `GuardTaskHandle::wake()` + 水平对账 + `sender = "monitor"` |
| Roster 状态/末帖/模型 + Board 分页/过滤/Follow | `swarm/get` + `swarm/board/list` 正逆序游标 |
| 写隔离、保用户无关改动、`land-before-remove` 与归因落地 | 子 `session_id` 优先 worktree + `WorktreeCommand::Land` / `Remove` |
| 独立 Verifier 注入缺陷退回修复重验集成结果 | Verifier `@author` 发 `changes_requested` 唤醒修复再复验 |
| Quota 暂停单次报错、禁重试、显式触发恢复；`waiting` 切模型 | `paused_quota` 状态规则 + `swarm/member/model` |
| 审批跨 Swarm 可见与解决；直发不进看板；取消保现场；证据报告 | `load_swarm_member_session` 放行 + `swarm/message_member` + `swarm(complete)` |

### 6.3 后续演进（不阻塞一期）与待拍板项

- **二期演进**：跨 Personal Agent 成员委派、Worker 本地受权 MCP（兼容 ACP）、跨机验证交接、看板回放与提及图，以及与 [#292](https://github.com/apilots/talos/issues/292) 跨 Session 只读/直发工具组合。
- **待维护者确认默认值**：`max_concurrency = 4`、Verifier 建议比例 `1 : 2..4`、写成员默认独立 `worktree`（只读/Verifier 默认 `inherit`）、`force_discard = true` 强删未落地 worktree 需二次确认。
