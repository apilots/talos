# Settings: Browser, Git, and Worktrees Management

**FEAT-072 · Draft** · 基于当前单机统一架构（[Spec 056](../archive/2026/refactor-056-server-worker-boundary/design.md)、[Spec 057](../refactor-057-connections-cutover/design.md)），沿用 [Desktop managed browser tabs](../feat-050-desktop-browser-tabs/design.md) 与 [Shared Worktrees for Kernel and ACP](../feat-071-shared-worktrees/design.md)。

## 1. 背景与当前架构边界

重构完成后，Talos 产品已收敛为 **Desktop（`app-server`）**、**Server（单节点 `talos-server`）** 与 **TUI / CLI（`talos`）** 三种运行形态（外加无业务数据的连接面 `talos-connections`）；历史上独立的 `talos-worker` 与 Managed Talo 已退役。

在此架构下，Settings 中与内置能力、仓库工作流相关的配置仍有两处明显断层：

1. **Browser 入口割裂**：启停开关藏在 `Settings → MCP servers`（依赖 `OFFICIAL_BROWSER_PLUGIN_ID` 特判隐藏设置/卸载按钮）；而浏览器选择（`Talos browser` / `My Chrome`）与 Chrome 连接操作藏在右侧 Computer 面板的 [ComputerBrowserConfiguration](../../talos-app/web/src/features/computers/ComputerBrowserConfiguration.tsx)。
2. **Git / Worktrees 缺少配置与查看入口**：`feat-071` 已交付共享 Worktree 运行时，但 `talos/` 分支前缀、`<talos_home>/worktrees` 根目录、创建前是否 `git fetch` 仍为硬编码；Git 协作偏好（Commit / PR 指令、PR 合并策略、Draft PR、`--force-with-lease`）及当前 Computer 的 Worktrees 总览与清理均无统一入口。

### 目标

1. **Settings 导航收口**：在 `Extensions` 下新增 `Browser` Tab；新增 `Coding` 分组，下设 `Git` 与 `Worktrees` 两个 Tab。
2. **`MCP servers` 只读引导**：保留一行只读的内置 Browser 项（显示当前启停与工具状态），点击引导跳转至 `/settings/browser`，不再在 MCP 列表直接做详情配置或卸载。
3. **持久化配置统一归口 `talos.yaml`**：`browser` 偏好、`git` 与 `worktree` 配置统一持久化在所选 Computer（Desktop 或 Server）的 `$TALOS_HOME/conf/talos.yaml`，本机 TUI / CLI 共用同一份 `talos.yaml`；复用现有 `ConfigStore`、`ConfigPath` / `ConfigValue` / `ConfigResponse` 与 `/v1/config/:path` 通道，不引入新的配置文件或业务表。
4. **单一事实源与既有安全边界**：
   - Browser 的 `enabled` 状态继续由官方 Browser Plugin 生命周期单一拥有，不在 `talos.yaml` 重复持久化第二份 `enabled`。
   - Browser 的目标切换、Chrome 连接与控制权状态继续由 `BrowserRuntime` 拥有（`BrowserOperation` + `expectedRevision` 乐观并发）。
   - Worktree 删除继续遵守 `feat-071` 安全边界：Agent 通过 CLI 发起的删除必须走显式 Owner 审批，不受 UI 的 `ask_before_delete` 开关绕过；UI 手动删除复用 [remove.rs](../../talos-rs/crates/orchestration/service/src/workspace/worktree/remove.rs) 的 clean & merged 校验，绝不强制删除脏目录或主工作树。

### 非目标

- 不引入验证码代解（Solve CAPTCHAs）。
- 不引入 Codex 专属的 `/review` 交付模式（Inline / Detached）。
- 首期不做后台自动回收旧 Worktree（`auto_delete` / `keep_count` / recovery snapshot）与 `Environments` 初始化脚本子 Tab（架构预留）。
- 不在 Settings 页面内嵌远程桌面画面（带浏览器运行包的 Server 实时画面仍保留在右侧 Computer 面板）。

---

## 2. 运行形态能力矩阵（Desktop / Server / TUI）

Settings 页按当前选中的 Computer（`useSelectedComputerId()`）自动路由配置与运行态，各形态表现如下：

| 运行形态 | 配置文件 | Browser 能力（`BrowserHostKind`） | Git / Worktrees |
| --- | --- | --- | --- |
| **Desktop**（`app-server`） | `$TALOS_HOME/conf/talos.yaml` | `Desktop`：可选 **Talos browser**（Desktop 自带浏览器）或 **My Chrome**（外接授权 Chrome）；支持本地打开与桌面链接/地址栏偏好 | 完整读写配置 + Computer Worktrees 查看与安全清理 |
| **Server（含浏览器包）**（`talos-server` + `browser/runtime.json`） | `$TALOS_HOME/conf/talos.yaml` | `Docker`（容器化浏览器包）：提供 **Talos browser**（此 Computer 的独立浏览器）；实时画面与远程接管在右侧 Computer 面板操作 | 完整读写配置 + Computer Worktrees 查看与安全清理 |
| **Server（纯服务）**（`talos-server`，无浏览器包） | `$TALOS_HOME/conf/talos.yaml` | `Server`：`targets = []`，Browser 页明确提示这台 Computer 的浏览器暂不可用 | 完整读写配置 + Computer Worktrees 查看与安全清理 |
| **TUI / CLI**（`talos`） | 共用本机 `$TALOS_HOME/conf/talos.yaml` | 复用同 `TALOS_HOME` 下的插件状态与配置 | 自动消费 `talos.yaml` 中的 `git` 与 `worktree` 配置 |

---

## 3. Settings 信息架构与导航

更新 [SettingsNavigation.tsx](../../talos-app/web/src/features/settings/components/SettingsNavigation.tsx) 与 [useSettingsPage.ts](../../talos-app/web/src/features/settings/hooks/useSettingsPage.ts)：

| 分组 | Section ID | 路由 | 权限要求 |
| --- | --- | --- | --- |
| Personal | `profile` / `general` / `account` / `appearance` / `models` / `agent-providers` / `personalization` | `/settings/...` | 保持现有规则 |
| Extensions | `web-search` | `/settings/web-search` | `canManageConfig` |
| Extensions | **`browser`**（新增） | `/settings/browser` | 认证可读；启停与修改需 `canManageConfig` |
| Extensions | `mcp-servers` | `/settings/mcp-servers` | 保持现有规则 |
| **Coding**（新增） | **`git`**（新增） | `/settings/git` | `canManageConfig` |
| **Coding**（新增） | **`worktrees`**（新增） | `/settings/worktrees` | `canManageConfig` |
| Advanced | `server` | `/settings/server` | 保持现有规则 |
| About | `contributors` | `/settings/contributors` | 保持现有规则 |

---

## 4. 持久化配置契约（`talos.yaml`）

在 `talos-rs/crates/infra/config/src/domains/` 中新增 `browser.rs`、`git.rs`、`worktree.rs`，并挂载到顶层 `Config`（全部 `#[serde(default)]` 向后兼容旧配置文件）：

```yaml
browser:
  # 仅存持久化展示与打开偏好；enabled 归官方 Browser Plugin 单一拥有
  link_open_destination: in_app          # in_app | system_browser
  local_url_open_destination: in_app     # in_app | system_browser
  show_full_url: false

git:
  branch_prefix: "talos/"
  pr_merge_method: squash                # merge | squash | rebase
  always_force_push: false               # 使用 --force-with-lease
  create_draft_prs: false
  commit_instructions: ""
  pr_instructions: ""

worktree:
  root: null                             # null 或空字符串表示默认 <talos_home>/worktrees
  fetch_before_create: false
  ask_before_delete: true
```

### 校验与边界规则

1. **`git.branch_prefix`**：默认 `"talos/"`。允许空字符串（不加前缀）；非空时必须通过 Git ref 前缀合法性校验（禁止以 `-` 或 `/` 开头、禁止 `..` / 空白 / 控制字符 / `~^:?*[\\`）。
2. **`git.commit_instructions` / `git.pr_instructions`**：默认空字符串，上限 `4096` 字符。
3. **`worktree.root`**：`None` 或空字符串回退 `<talos_home>/worktrees`；非空时必须为绝对路径，禁止 `..` 路径穿越段，并沿用 [target.rs](../../talos-rs/crates/orchestration/service/src/workspace/worktree/target.rs) 的 symlink / canonicalize 安全校验。
4. **`browser` 偏好**：仅在 `Desktop` 宿主生效；在 `Server` 上界面隐藏仅 Desktop 有效的本地打开选项。

---

## 5. 协议与后端集成

### 5.1 Config API 扩展

扩展 [config_api.rs](../../talos-rs/crates/common/types/src/config_api.rs)、[misc.rs](../../talos-rs/crates/gateway/http/src/server/misc.rs) 与 [store.rs](../../talos-rs/crates/infra/config/src/store.rs)：

- `ConfigPath` 新增：`Browser`、`Git`、`Worktree`（HTTP 路径 `/v1/config/browser`、`/v1/config/git`、`/v1/config/worktree`）。
- `ConfigValue` / `ConfigResponse` 新增对应变体：`Browser(BrowserPreferencesConfig)`、`Git(GitConfig)`、`Worktree(WorktreeConfig)`。
- `requires_runtime_reload()` 均为 `false`（按次读配置生效，不重建 Agent runtime）。
- `YamlConfigStore` 仅更新对应顶层 YAML 节点，保留其他无关配置与环境变量占位符；协议变更后执行 `just gen-app-protocol` 同步 JSON Schema 与 TypeScript SDK。

### 5.2 Computer 级 Worktree 查询与清理接口

现有 `GitWorktreeRequest` 绑定单个 `session_id`。为支撑 `Settings → Worktrees` 中的仓库分组列表，新增 Computer 级管理接口（需认证且具备 `canManageConfig`）：

- `WorktreeInventoryListRequest { node_id?: string }` → 按主仓库（`repo_root` / `repo_name`）分组返回当前 Computer 记录的 Worktrees：
  - `checkout`（绝对路径）、`branch`（分支名或 `null` 表示 detached HEAD）
  - `state`：`active`（关联会话存在运行中 Turn）/ `idle` / `missing`（磁盘目录缺失）
  - `dirty`（是否存在未提交/未跟踪改动，用于提前标注安全提示）
  - `sessions`：绑定到该 checkout 的会话摘要（`session_id`、`title`、`active_turn`）
- `WorktreeInventoryRemoveRequest { node_id?: string, checkout: PathBuf, merged_into?: String }`：
  - 复用 [remove.rs](../../talos-rs/crates/orchestration/service/src/workspace/worktree/remove.rs) 的安全检查：拒绝删除主仓库、运行中会话占用的目录、脏目录或未合入目录；成功后解除空闲会话绑定并保留 Git 分支。

### 5.3 运行时消费点

| 消费模块 | 行为变更 |
| --- | --- |
| [target.rs](../../talos-rs/crates/orchestration/service/src/workspace/worktree/target.rs) & [placement.rs](../../talos-rs/crates/orchestration/service/src/workspace/worktree/placement.rs) | 1. 根目录改为读取 `config.worktree.root`（空则 `<talos_home>/worktrees`）。<br>2. 分支命名与冲突检测改用 `config.git.branch_prefix`（默认 `talos/`）。<br>3. 若 `config.worktree.fetch_before_create == true`，在解析 `base_ref` 前执行带超时的 `git fetch --prune`。 |
| 共享便携式 System Skill `git`（[builtins/git/SKILL.md](../../talos-rs/crates/action/skills/builtins/git/SKILL.md)、[prompt.rs](../../talos-rs/crates/action/skills/src/prompt.rs)、[provider-kernel](../../talos-rs/crates/agent/provider-kernel/src/execution.rs)、[provider-acp](../../talos-rs/crates/agent/provider-acp/src/prompt/skills.rs)） | 遵循 Talos 渐进披露（progressive disclosure）原则，与 `artifacts`、`swarm` 一致：在 Git 目录的普通 Turn 中，Kernel 仅在 `Available skills:` 暴露一行摘要，**不**向普通 Turn 自动注入全文；当用户通过 `$git` 提及或显式 `SkillSelection("git")` 选中时，通过共享 `LocalSkillProvider` 动态展开并注入用户配置的 Git 偏好（分支前缀、PR 合并方式、Draft PR、`--force-with-lease`）以及非空的 `commit_instructions` / `pr_instructions`，同时生效于 **Kernel** 与 **ACP**（含热复用 ACP 适配器）；非 Git 目录中不暴露也不注入。 |
| Desktop Browser Host (`talos-app/desktop/src/`) | 消费 `talos.yaml` 中 `browser` 偏好控制链接打开目标与地址栏完整 URL 显示；提供当前账户受管浏览器 partition 数据清理动作。 |

---

## 6. UI 交互规范

页面严格遵循 Talos Settings 现有视觉规范（`max-w-[760px]` 单列宽度、`rounded-[1.05rem]` 分组卡片与行内分隔线、统一控件高度与底部 `SettingsConfigSaveFooter` 脏状态保存栏）。**界面文案面向用户，不暴露底层配置文件名（如 `talos.yaml`、`browser/runtime.json`）或存储路径**，仅展示生效时机提示（如“更改将在保存后立即生效” / “更改将在下一次对话或新建分支时生效”）。

### 6.1 `Extensions → Browser`

1. **顶部主开关卡片**：
   - 标题 `Browser` + 启用/工具数徽章 + 右侧 Switch（调用现有 `enablePlugin` / `disablePlugin` 操作 `OFFICIAL_BROWSER_PLUGIN_ID`）。
   - 关闭或活动 Turn 冲突时内联展示状态提示，并禁用下方目标切换。
2. **Browser to automate（直接复用并整合 `ComputerBrowserConfiguration`）**：
   - **Desktop**：单选卡片展示 **Talos browser**（Desktop 自带浏览器）与 **My Chrome**（外接授权 Chrome，选中时展示 Chrome 136+ 调试要求与 `Connect Chrome / Disconnect`）。
   - **Server（含浏览器包）**：展示 **Talos browser**（该 Server 的独立浏览器，登录态保留在独立配置中）及就绪状态徽章。
   - **Server（纯服务）**：展示明确提示“这台 Server 未包含浏览器运行环境（Browser unavailable）”，不展示无效单选项。
3. **Control state & quick actions**：
   - 展示当前控制态（Agent 可操作 / 已暂停等），提供 `Pause agent` / `Resume agent`；Desktop 选中自带浏览器时提供 `Open browser`；含浏览器包的 Server 提示通过右侧 Computer 面板查看实时画面与接管。
4. **常规偏好（仅 Desktop 宿主展示，写入 `talos.yaml · browser`）**：
   - 区块右上角提供 **`导入…`** 入口（PR 2 实现）：打开「从外部浏览器导入」弹窗（与参考设计完全一致），支持选择来源浏览器及 Profile，提示导入前先完全关闭所选外部浏览器，提供 4 项可勾选导入开关：
     - **已保存的密码（Saved passwords）**（默认开启）
     - **Cookies**（默认开启）
     - **浏览历史（Browsing history）**（默认开启）
     - **扩展程序（Extensions）**（默认关闭）
   - `网页链接打开方式`、`本地开发地址打开方式`、`地址栏显示完整 URL`、`清理浏览数据` + 底部保存栏。

### 6.2 `Extensions → MCP servers`（只读引导行）

- 列表中遇到内置 `Talos Browser`（`isOfficialBrowserPlugin`）时，**不渲染启用开关、设置按钮或卸载按钮**。
- 改为渲染一行**只读引导行**：名称 `Talos Browser` + `Built-in` 徽章 + 当前启停/连接/工具数状态 + 右侧 `Configure in Browser →` 跳转按钮（路由至 `/settings/browser`）。
- 其余外部与插件 MCP 服务器保持现有交互不变。

### 6.3 `Coding → Git`

单页表单卡片（写入 `talos.yaml · git`，底部 `SettingsConfigSaveFooter`）：
- **Branch prefix**：文本输入（placeholder `talos/`）+ 实时分支名预览（如 `talos/fix-payment-tests`）。
- **Pull request merge method**：分段选择（`Merge` | `Squash` | `Rebase`）。
- **Always force push**：Switch（`--force-with-lease`）。
- **Create draft pull requests**：Switch。
- **Commit instructions** / **Pull request instructions**：多行 Textarea（带字符计数 `N / 4096`）。

### 6.4 `Coding → Worktrees`

分为上下两区：
1. **Creation and cleanup**（写入 `talos.yaml · worktree`，带保存栏）：
   - **Worktree root**（留空默认 `<talos_home>/worktrees`）
   - **Fetch before creating worktrees**（Switch）
   - **Ask before deleting worktrees**（Switch；附注仅作用于手动删除，不影响 Agent 发起删除的独立审批）
2. **Worktrees 列表**（带刷新按钮，按仓库分组折叠）：
   - 每条记录展示关联会话标题（含 `+N more chats`）、分支徽章、完整路径、状态（Running / Uncommitted changes / Idle / Missing），以及复制路径、安全移除按钮。
   - 处于 Running 或存在未提交改动时禁用移除并提示原因；开启 `Ask before deleting` 时弹出二次确认框（明确说明保留 Git 分支）。

---

## 7. 双 PR 交付计划与验证

整体拆分为 **两个独立 PR** 顺序交付：

| PR | 交付范围 | 依赖与边界 |
| --- | --- | --- |
| **PR 1：Settings 浏览器 / Git / Worktrees 配置与管理** | • Settings 导航重构（`Extensions` 新增 `Browser`；新增 `Coding` 分组含 `Git`、`Worktrees`）<br>• `MCP servers` 保留内置 `Talos Browser` 只读引导行<br>• `Browser` Tab 核心管理（启停、目标选择、Chrome 连接、暂停/恢复、打开浏览器、Desktop 常规偏好）<br>• `talos.yaml` 新增 `browser` / `git` / `worktree` 配置域与 Config API（含 `just gen-app-protocol`）<br>• 运行时消费：分支前缀、Worktree 根目录、`fetch_before_create`、Git/PR Prompt 注入、Computer 级 Worktrees 列表与安全移除 | 不含外部浏览器数据导入；所有既有安全边界（Plugin 单一 `enabled`、Agent 删除独立审批、`remove.rs` 校验）保持不变。 |
| **PR 2：Desktop 外部浏览器数据导入** | • `Browser` Tab「常规偏好」区块新增 **`导入…`** 按钮与「从外部浏览器导入」弹窗（与参考设计一致：来源浏览器/Profile 选择、关闭浏览器提示，以及 `Saved passwords` / `Cookies` / `Browsing history` / `Extensions` 四项独立开关）<br>• 优先调研并复用成熟的开源浏览器数据导入库（不自研底层数据库与系统钥匙串解密轮子），将导入数据持久化到当前账户的 Desktop 浏览器本地存储 | 仅在 Desktop 宿主生效；按所选库与平台能力做好结果反馈与跨平台验收。 |

**验证要求**：Rust `just fmt-check` + 定向 `just test -p <crate>`；协议变更执行 `just gen-app-protocol`；前端 `pnpm --dir talos-app check:repo` 与对应 Vitest；UI 交付前进行真实运行态 Light/Dark 双主题与多视口截图验收。
