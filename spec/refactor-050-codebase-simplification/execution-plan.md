# Talos 去冗余与样板收敛可执行实施手册

本手册配套 [去冗余与样板收敛总设计](design.md)（`refactor-050`），在**不改分层、不合并 61 个 Crate、保留核心 SPI、全组件同步升级**的前提下，通过「**Phase 1 渐进式 PB 融合 + Phase 2 北向单源化 + Phase 3 模块内去重 + Phase 4 测试收敛**」，将全案拆解为 **15 个可独立开发、独立评审、独立回滚的 PR 级任务单元**。

## 总体执行纪律

1. **禁止大爆炸提交**：每个任务（`T1.1`–`T4.1`）对应一个独立 PR；合入前必须通过该任务列出的全部验证命令。
2. **禁止动分层与 Crate 边界**：所有重构严格保持 `talos-rs/Cargo.toml` 现有 61 个成员与 `scripts/check_product_dependencies.py` 的单向依赖规则不变。
3. **验证工具约定**：
   - Rust 单测/集成测统一使用 `just test -p <package>`（Nextest）。
   - 前端统一使用 `pnpm --dir talos-app check:repo`。
   - 协议生成物统一使用 `just gen-app-protocol` 验证无漂移。
   - 依赖与产品边界统一使用 `just deps-check`。

---

## 任务依赖总览

```text
[T1.1] ──> [T1.2] ──> [T1.3] ──> [T1.4] ──> [T1.5]   (Phase 1: 1A 同步迁移直接与反向调用 -> 1B 公开域 Proto-First)
                                               │
[T2.1] ──> [T2.2] ──> [T2.4]                   │      (Phase 2: 北向单源展开，可与 1A 并行)
   │                                           │
   └─────> [T2.3] ───────────────────────────> [T3.5] (TS SDK 自动生成 -> Web 内部去重)

[T3.1] store | [T3.2] config+llm | [T3.3] tools | [T3.4] tui   (Phase 3: 各模块内部去重，相互独立)

[T4.1] 测试表驱动化 + E2E 公共脚本收敛                        (Phase 4: 随 P1-P3 分批推进或收尾)
```

---

## Phase 1：渐进式 PB 融合方案（多语言 Worker + 零手写映射）

### `T1.1` 引入 `prost_helpers`、`FileDescriptorSet` 导出、Worker 能力声明与 `.proto` 门禁
- **前置依赖**：无
- **涉及路径 / Crate**：
  - `talos-rs/crates/orchestration/agent-pb/{build.rs,proto/connection.proto}`
  - 轻量 `prost_helpers` 派生宏工具（用于 `agent-pb` `.type_attribute` 注入）
  - CI / 脚本（当前描述符 lint 和绑定生成检查）
- **执行步骤**：
  1. 在 `agent-pb/build.rs` 启用 `file_descriptor_set_path`，生成并导出 `descriptor.bin` 给下游 `agent-protocol` 构建期读取。
  2. 为 `agent-pb` 注入 `prost_helpers`（`AnyPB` 风格）派生，自动为生成 message 提供 `get_<field>()` / `take_<field>()` / `get_<oneof>()` 安全读取方法。
  3. 连接握手携带 Worker 实现的模块能力，同步更新 Server 读取与分派逻辑。
  4. 校验本次提交的描述符可生成两端绑定，测试完整能力与部分能力 Worker 的调用分派。
- **预期净删行数**：约 `+350` ~ `+100` 行（基础设施铺路阶段）
- **验证命令**：
  - `just test -p agent-pb`
  - `just test -p agent-protocol`
- **完成判据（DoD）**：`agent-pb` 编译产出 `descriptor.bin` 与 `prost_helpers` 访问器，当前描述符检查与原有连接测试通过。

### `T1.2` 建立 `FileDescriptorSet` 编译期映射生成器并迁移 84 个 Enum 与首批域
- **前置依赖**：`T1.1`
- **涉及路径 / Crate**：
  - `talos-rs/crates/orchestration/agent-protocol/build.rs`
  - `talos-rs/crates/orchestration/agent-protocol/src/{node_pb,connection_pb,desktop_pb,automation_pb,environment_skills_pb}*.rs`
- **执行步骤**：
  1. 在 `agent-protocol/build.rs` 编写约 350 行的编译期代码生成器（读取 `agent-pb` 的 `descriptor.bin` + 极简声明式规则表），自动生成枚举（沿用各字段既有零值、缺省和未知值处理规则）、同构 struct 与 `oneof` 的 `encode_*`/`decode_*`。
  2. 保留 `node_pb.rs` 等处的业务规则校验（非空、重复 ID 检查）为显式 `validate_*` 钩子函数，由生成代码自动调用；不给 `talos-types` 添加任何 proto 依赖。
  3. 切换 84 个 `enum` 及 Node / Connection / Desktop / Automation / Skills 域走自动生成转换，删除对应手写 `*_pb*.rs` 样板。
- **预期净删行数**：**-2,800 ~ -3,800 行**（生产代码）
- **验证命令**：
  - `just test -p agent-protocol`
  - `just test -p agent-client`
  - `just test -p talos-agent`
  - `just test -p talos-control-plane`
- **完成判据（DoD）**：用缺省字段、显式零值、未知枚举值对照原解码结果，覆盖 `ReasoningReplay::ProtocolDefault` 与无效的 `NodeMode`；转换结果与手写实现逐字段等价，全部原 `*_pb_tests` 与控制面注册/节点单测通过。

### `T1.3` 全量迁移 Environment / Plugins / Harness 重型域并清空手工 1:1 `*_pb*`
- **前置依赖**：`T1.2`
- **涉及路径 / Crate**：
  - `talos-rs/crates/orchestration/agent-protocol/src/{environment_pb,environment_plugins_pb,environment_config_pb,environment_memory_pb,environment_browser_pb,harness_pb,execution_events_pb,execution_state_pb,session_fork_pb,session_title_pb,dream_pb,error_pb,resources_pb}*`
- **执行步骤**：
  1. 将 Environment（Plugins / Browser / Config / Memory / Worktree）、Harness 流式事件、Execution State、Dream 与 Error 映射全部接入 `FileDescriptorSet` 规则表生成。
  2. 显式保留全仓约 43 处业务校验钩子，彻底删除 54 处恒等 `.map(...).transpose()?` 空转与其余手写 `*_pb*` 转换文件。
- **预期净删行数**：**-5,500 ~ -6,800 行**（生产代码）
- **验证命令**：
  - `just test -p agent-protocol`
  - `just test -p agent-client`
  - `just test -p talos-agent`
  - `just test -p talos-service`
- **完成判据（DoD）**：`agent-protocol/src/` 不再保留手工逐字段 `encode_*`/`decode_*` 搬运文件；Turn 执行与插件操作单测全量通过。

### `T1.4` 同步迁移两条传输路径并生成 `agent-client` / `agent/src/rpc*` 路由
- **前置依赖**：`T1.3`
- **涉及路径 / Crate**：
  - `talos-rs/crates/orchestration/agent-pb/proto/{connection,environment,harness,node,resources,desktop,automation}.proto`
  - `talos-rs/crates/orchestration/agent-client/src/{environment,remote,remote_harness,resources,node,desktop}.rs`
  - `talos-rs/crates/orchestration/agent/src/{rpc,rpc_environment,rpc_streams,rpc_connect,rpc_registration}.rs`
  - Server 注册与 Worker 建连：`talos-rs/crates/app/talos-base/src/agent_node_rpc.rs`、`talos-rs/crates/orchestration/agent-client/src/worker_connection.rs`
- **执行步骤**：
  1. 逐项核对现役直接 gRPC 调用、反向 Connect、Server 注册点及 Worker 建连入口。在同一 PR 中迁移受影响的定义与两端调用，移除已替代的服务声明。
  2. 从现有客户端与分发实现提取逐方法映射，显式记录 gRPC 方法、请求/响应变体、流式方向、`RequestMode` 和超时策略。生成时对照描述符校验签名，允许多个请求映射到同一响应。
- **生产净变化**：计入方法表和生成器后实测。
- **验证命令**：
  - `just deps-check`
  - `just clippy`
  - `just test -p talos-agent`
  - `just test -p talos-worker`
  - `just e2e-group 01_models`
- **完成判据（DoD）**：同一提交构建的 Server 与 Worker 完成注册、Connect 和直接 Harness 调用。反向连接测试覆盖 `Start` 与 `CompactSession` 共用 `Run`、`SubmitInput` 的控制流模式、超时与取消，Remote Worker E2E 通过。

### `T1.5` 阶段 1B 试点：`.proto` 扁平拆分、二级信封演进与 `talos-types` 依赖 PB 复用
- **前置依赖**：`T1.4`、`T2.1`
- **涉及路径 / Crate**：
  - `talos-rs/crates/orchestration/agent-pb/{Cargo.toml,build.rs}` 与 `proto/{common/,*.proto}`
  - 试点公共模块（`skills`、`browser`、`plugins`、`automation` 公开状态）与 `talos-rs/crates/common/types/`（新增对 `agent-pb` 依赖）
- **执行步骤**：
  1. 在现有协议树内按域切换到二级命令信封，同步更新发送端、授权检查、服务端分发与失败响应解码，删除该域已替代的认证字段、错误包装和编解码。
  2. 将 `tonic` 隔离进 `agent-pb` 可选 `grpc` feature（默认仅依赖轻量 `prost` + `serde`/`schemars`/`ts-rs` 派生），使 `talos-types` 无环依赖 `agent-pb` 且不触发 `just deps-check` 违规。
  3. 为试点域生成当前 JSON Schema 与 TS 类型；同步更新 SDK、Web 和 Desktop，以服务端实际 JSON 验证枚举和 `oneof` 的消费行为。
  4. 保留 `talos-types` 不淘汰：对试点纯透传公开模块直接 `pub use` PB 结构并清理纯镜像手抄定义；在 `talos-types` 中统一沉淀扩展 Trait 公共方法（如 `priority()`、构造/展示辅助）与局部强类型转换（`String` ⇄ `PathBuf`、newtype ID、`From`/`TryFrom`）；私有对象（凭证、租约、DB Row 等）严格隔离于纯 Rust 私有模块。
- **生产净变化**：以协议、适配层及调用方全部切换后的实际差值结算。
- **验证命令**：
  - `just deps-check`
  - `just gen-app-protocol`
  - `just test -p agent-pb -p agent-protocol -p talos-types -p talos-app-protocol`
  - `pnpm --dir talos-app check:repo`
- **完成判据（DoD）**：依赖检查通过，同版 Server/Worker 覆盖认证成功、认证拒绝与业务失败。SDK 能解码当前响应，前端通过类型检查，`talos-types` 扩展方法及转换测试通过。

---

## Phase 2：北向 110+ API 单源宏展开与 TS SDK 自动生成

### `T2.1` 在 `talos-app-protocol` 建立单源清单宏 `gateway_api_manifest!`
- **前置依赖**：无（可与 Phase 1A 并行）
- **涉及路径 / Crate**：
  - `talos-rs/crates/gateway/app-protocol/src/{lib,client_method,requests,request_routing,schema}.rs`
- **执行步骤**：
  1. 设计 X-Macro 清单宏 `gateway_api_manifest!`，把 ~110+ 个产品 RPC 方法的 `method_str`、`fn_name`、`Req`、`Resp`、`RoutePolicy`、`Mode` 集中在一张表内并允许下游 crate 传入回调宏消费。
  2. 让清单宏自动展开 `ClientMethod` 枚举、JSON-RPC 请求解码、路由分类（`request_routing`）及 Schema/TS 注册清单。
  3. 生成当前版本的 `app-protocol.ts`，将协议清单、生成物和受影响的调用方一并提交。
- **预期净删行数**：**-1,400 ~ -2,000 行**（生产代码）
- **验证命令**：
  - `just test -p talos-app-protocol`
  - `just gen-app-protocol`
- **完成判据（DoD）**：生成物可重复生成，同版 JSON-RPC 请求可解码，TS 调用方通过类型检查。

### `T2.2` 用清单宏展开 `gateway/core`、`gateway/app-server`、`apps/sdk` 与 `apps/sdk-embedded` 转发样板
- **前置依赖**：`T2.1`
- **涉及路径 / Crate**：
  - `talos-rs/crates/gateway/core/src/{gateway,gateway_service}.rs`
  - `talos-rs/crates/gateway/app-server/src/application/dispatch.rs`
  - `talos-rs/apps/sdk/src/app_server/gateway.rs`
  - `talos-rs/apps/sdk-embedded/src/gateway.rs`
- **执行步骤**：
  1. **保留四个 crate 各自独立存在**，仅将各自内部手抄 110+ 遍的机械转发代码替换为消费 `talos_app_protocol::gateway_api_manifest!` 的局部宏展开。
  2. `gateway/core` 自动展开 `Gateway` trait 与 `ServiceGateway` 默认委托实现（特例方法通过 `overrides` 保留）。
  3. `gateway/app-server` 消除 `dispatch.rs` 732 行手写 `match`。
  4. `apps/sdk` 与 `apps/sdk-embedded` 各自基于清单宏展开 `GatewayClient` impl（`sdk-embedded` 保留本地/远程二选一逻辑与 overrides）。
- **预期净删行数**：**-3,000 ~ -4,000 行**（生产代码）
- **验证命令**：
  - `just test -p talos-gateway`
  - `just test -p talos-app-server`
  - `just test -p talos-sdk`
  - `just test -p talos-sdk-embedded`
- **完成判据（DoD）**：四处重复方法实现改为单源宏展开，所有 RPC 与嵌入式集成测试通过。

### `T2.3` 扩展 `just gen-app-protocol` 生成 TS SDK 客户端方法并瘦身 `ts-sdk`
- **前置依赖**：`T2.1`
- **涉及路径 / Crate**：
  - `talos-rs/crates/gateway/app-protocol/examples/generate_app_protocol_artifacts.rs`
  - `talos-app/ts-sdk/packages/core/src/{client.ts,app-server.ts,types.ts,adapters.ts}`
- **执行步骤**：
  1. 扩展 `generate_app_protocol_artifacts`，在生成 `app-protocol.ts` 的同时生成强类型方法绑定 `generated/gateway-client.ts`。
  2. 让 `client.ts`（969 行）与 `app-server.ts`（643 行）复用生成的强类型方法表，仅保留连接生命周期、重连、事件订阅与浏览器/Desktop 适配。
  3. 同步更新使用变更签名的 SDK 调用方及相应测试。
- **预期净删行数**：**-1,200 ~ -1,800 行**（生产代码）
- **验证命令**：
  - `just gen-app-protocol`
  - `pnpm --dir talos-app check:repo`
- **完成判据（DoD）**：`pnpm --dir talos-app check:repo` 全量通过，`web` 与 `desktop` 使用本次生成的绑定完成业务调用。

### `T2.4` 统一 `gateway/http` 标准 JSON 端点适配宏
- **前置依赖**：`T2.2`
- **涉及路径 / Crate**：
  - `talos-rs/crates/gateway/http/src/server/*.rs`
- **执行步骤**：
  1. 区分 `gateway/http/src/server/` 下的「标准 JSON 请求→`Gateway` 调用→JSON 响应」与「流式/多部分/SSE/OAuth/文件预览」。
  2. 为标准端点提取统一路由绑定宏，收拢重复的 `Actor` 提取、路由选路与 `TalosError` HTTP 状态映射，同步迁移受影响的 URL、HTTP 方法及调用方。
  3. 原生保留 `file_preview.rs`、`files.rs`、`events.rs` 等非标端点。
- **预期净删行数**：**-1,500 ~ -2,200 行**（生产代码）
- **验证命令**：
  - `just test -p talos-gateway-http`
  - `just e2e-group 01_models`
- **完成判据（DoD）**：同版调用方可访问迁移后的 REST 路由，预览、SSE、认证和错误映射测试通过。

---

## Phase 3：单模块内部局部去重（严禁跨层合并 Crate）

### `T3.1` `orchestration/store` 内部去重：SQLite `:memory:` 替代 `mock_store` 与抽取 SQL Helper
- **前置依赖**：无
- **涉及路径 / Crate**：
  - `talos-rs/crates/orchestration/store/src/{session,project,profile}/mock_store.rs`
  - `talos-rs/crates/orchestration/store/src/{session,execution,memory,node,automation}/`
- **执行步骤**：
  1. 在 `store` 内部提供 `TestSqliteStore::in_memory()`（基于 `sqlx` SQLite `:memory:` 自动运行迁移），将依赖 `mock_store.rs` 的单测迁移至真实 SQLite 内存库。
  2. 删除 `session/mock_store.rs`、`project/mock_store.rs`、`profile/mock_store.rs` 及孤立纯内存替代实现。
  3. 抽取通用 SQLite 行映射宏/helper（JSON 字段编解码、时间戳、分页查询），收拢重复 `FromRow`/绑定样板。
- **预期净删行数**：**-2,000 ~ -3,500 行**（生产与测试边界胶水）
- **验证命令**：
  - `just test -p talos-store`
  - `just test -p talos-service`
- **完成判据（DoD）**：所有单测通过真实 SQLite `:memory:` 跑通；迁移一致性测试 100% 通过。

### `T3.2` `infra/config` 与 `common/llm` 内部样板去重（保留各自 Crate 独立）
- **前置依赖**：无
- **涉及路径 / Crate**：
  - `talos-rs/crates/infra/config/src/{validate.rs,store.rs,loader.rs,domains/*.rs}`
  - `talos-rs/crates/common/llm/{provider,anthropic,bailian,deepseek,openrouter,ollama,openai}/`
- **执行步骤**：
  1. 在 `infra/config` 内部抽取声明式校验规则宏，消除 `validate.rs` 与 `domains/*.rs` 重复的范围/URL/路径校验与环境变量覆盖样板（完整保留 `upgrade.rs` 升级行为）。
  2. **保留 `common/llm/*` 7 个 crate 各自独立**，在 `talos-llm-provider` 中沉淀公共的 OpenAI-compatible 请求/header/SSE 流式模板，删减各子 crate 内复制粘贴的请求构造与流式解析代码。
- **预期净删行数**：**-2,300 ~ -4,000 行**（生产代码）
- **验证命令**：
  - `just test -p talos-config`
  - `just test -p talos-upgrade`
  - `just test -p talos-llm-provider -p talos-llm-openai -p talos-llm-deepseek -p talos-llm-bailian -p talos-llm-openrouter -p talos-llm-anthropic -p talos-llm-ollama`
- **完成判据（DoD）**：`just deps-check` 无异常，所有配置校验、升级与 LLM 协议测试通过。

### `T3.3` `action/tools` 内部参数解析、权限守卫与输出包装去重
- **前置依赖**：无
- **涉及路径 / Crate**：
  - `talos-rs/crates/action/tools/src/{tools,runtimes,handlers}/`
- **执行步骤**：
  1. 抽取统一工具包装器/宏，统一处理 JSON 参数反序列化、Workspace 路径守卫检查、`output_budget` 截断与错误投影。
  2. 收拢 `fs_read`/`fs_search`/`fs_glob`/`bash` 中重复的错误包装与摘要格式化逻辑。
- **预期净删行数**：**-2,000 ~ -3,500 行**（生产代码）
- **验证命令**：
  - `just test -p talos-tools`
- **完成判据（DoD）**：全部工具单元测试与 `sandbox_e2e_tests` 通过。

### `T3.4` `apps/tui` 合并 Picker / Render 样板
- **前置依赖**：无
- **涉及路径 / Crate**：
  - `talos-rs/apps/tui/src/{session_picker,model_picker,status_picker}.rs`
  - `talos-rs/apps/tui/src/{render,render_runtime}/`
- **执行步骤**：
  1. 抽取通用 `FilterablePicker<T>` 统一三个 Picker 的共有过滤、光标、滚动与渲染逻辑。
  2. 合并 `render` 与 `render_runtime` 中的重复排版、边框与滚动条样板。
- **生产净变化**：仅统计 Picker 和渲染实现的实际差值。`src/test_support/` 已由 `#[cfg(test)]` 隔离，基线归入测试口径。
- **验证命令**：
  - `just test -p talos-tui`
  - `just build -p talos-tui`
- **完成判据（DoD）**：TUI 交互与渲染单测全量通过，`talos-tui` 编译产物不含测试夹具。

### `T3.5` `talos-app/web` 内部去重（保持 FSD 分层不变）
- **前置依赖**：`T2.3`
- **涉及路径 / Crate**：
  - `talos-app/web/src/features/{settings,computers,chat,tracing}/`
  - `talos-app/web/src/shared/`
- **执行步骤**：
  1. 在 `features/settings/`（4,189 行）与 `features/computers/`（3,067 行）内部抽取配置驱动 `SchemaForm` 与通用列表/弹窗组件。
  2. 依托 `T2.3` 生成的 TS SDK 方法，移除 `features/chat/` 与 `shared/` 中的二次 API wrapper 与重复类型 adapter。
  3. 合并 `features/tracing/styles/*.css`（1,100+ 行）中的重复变量与布局类至共享 CSS tokens。
- **预期净删行数**：**-5,000 ~ -8,000 行**（生产代码）
- **验证命令**：
  - `pnpm --dir talos-app check:repo`
- **完成判据（DoD）**：前端 `typecheck`、`eslint`、`dependency-cruiser`、Vitest 单测与 Vite 构建全部通过。

---

## Phase 4：测试与 E2E 样板收敛（覆盖率零下降）

### `T4.1` 超大单测文件表驱动化、共享 Fixture Builder 与 `talos-e2e/scripts` 收敛
- **前置依赖**：对应模块的前序 Phase 稳定后分批合入
- **涉及路径 / Crate**：
  - `talos-rs/` 下超过 1,000 行的测试文件（`scroll_render_tests.rs`、`input_stream_tests.rs`、`registry_tests.rs`、`tool_loop_tests.rs`、`stream_tests.rs`、`runtime_tests.rs` 等）
  - `talos-e2e/scripts/`
- **执行步骤**：
  1. 为核心域建立紧凑的共享测试构建器（Fixture Builder），替代在几十个测试函数里重复构造 50 行配置/请求/上下文对象。
  2. 将输入变体类单测改写为表驱动循环；重构前记录并核对覆盖的用例分支清单，确保断言零丢失。
  3. 在 `talos-e2e/scripts/` 中将重复的启动、等待、HTTP/RPC 轮询与清理 Bash 函数收拢到公共辅助库。
- **预期净删行数**：**-50,000 ~ -70,000 行**（测试 / E2E 口径，不计入生产代码比例）
- **验证命令**：
  - `just test`
  - `just e2e`
- **完成判据（DoD）**：全量 Nextest 与 E2E 场景通过，用例覆盖分支矩阵与重构前一致。

---

## 代码量度量与进度追踪脚本规范

为保证各个 Phase 的去冗余成果可审计、不可作弊，全仓统一使用以下**标准度量口径**在每个 Phase 合入前后运行统计：

1. **统计范围**：仅计入 `git ls-files` 追踪的源码文件（`.rs`、`.ts`、`.tsx`、`.js`、`.jsx`、`.mjs`、`.cjs`、`.py`、`.sh`、`.sql`、`.css`、`.scss`、`.html`、`.proto`）；排除文档（`.md`/`.txt`）与配置/锁文件（`.json`/`.toml`/`.yaml`/`.lock`）。
2. **生产 vs 测试口径切分**：
   - `talos-e2e/**`、`talos-bench/**`、`talos-rs/apps/app-server-test-client/**`、`talos-rs/apps/tui/src/test_support/**`、路径含 `tests/`、`test/`、`__tests__/`、`fixtures/`、`mocks/`、`*_test*`、`*.test.*`、`*.spec.*` 的文件整体计入**测试口径**。
   - 其余 `.rs` 文件按 `#[cfg(test)]` 语法块剥离后，块外计入**生产口径**，块内计入**测试口径**。
3. **有效非空非注释行（SLOC）辅助校验**：每次报告净删行数时，必须同时附带**总行（Raw Lines）**与 **SLOC（去空行与注释）**，防止通过删注释/删空行制造虚假进度。
4. **Phase gates and integrated measurements**

| 检查点 | 生产代码总行 | 生产 SLOC | 累计生产净删（%） | 测试代码总行 | 验证命令状态 |
| --- | ---: | ---: | ---: | ---: | --- |
| Main `dfecef7a4` | 276,423 | 257,368 | 0.00% | 203,584 | Frozen baseline |
| PR `917a5932c` | 263,835 | 245,104 | 4.55% | 197,331 | [Previous checkpoint](#previous-checkpoint-at-917a5932c) |
| Worker, Session and Gateway | 262,226 | 243,609 | 5.14% | 196,133 | [Workflow acceptance](#workflow-acceptance) |
| Phase 1A 完成后 | — | — | 实测 | — | `just test` + `just deps-check` + `.proto` lint + 同版互通测试 |
| Phase 1B 完成后 | — | — | 实测 | — | `just gen-app-protocol` + 同版 JSON/TS 解码测试 |
| Phase 2 完成后 | — | — | 实测 | — | `just gen-app-protocol` + `check:repo` |
| Phase 3 完成后 | — | — | 实测 | — | `just test` + `check:repo` |
| Phase 4 完成后（终验） | — | — | 实测 | **目标 -30%~35%** | **全量门禁通过** |

## PR #271 review issue tracker

The comparison point is main `dfecef7a4`. The original targets still apply.
The maintainer requested that PR #271 remain Draft until they are met.

| ID | Review issue | Disposition | Status |
| --- | --- | --- | --- |
| R01 | Spec and baseline | Link both refactor-050 documents and use the same integrated main revision for production and tests. | Corrected |
| R02 | Phase 1B pilot | Skill, Browser and all 20 Plugin operations share the secondary ingress. Automation uses its Worker-to-Control-Plane RPC. Its required fields, typed enums, tagged schedules and origins retain their validation adapters. | Pilot implemented with semantic exceptions |
| R03 | Mirror DTOs | Reuse nine more prost messages directly, including Agent Definition read/update/delete, both metrics, question, search match and two configuration results. Keep provider kinds and validated identities typed. | Partial |
| R04 | Generator and registry size | The agent-protocol generator fell from 3,557 to 3,045 lines. All 84 translated enums come from descriptors. Only the 42 domain path exceptions require explicit bindings. The struct registry fell from 199 to 190 entries. | Size target open |
| R05 | RPC mappings | One descriptor pass resolves 45 direct and reverse methods. It derives the service client, request and response variants and streaming direction. Shared SessionRequest messages use the method name to select the right variant. Control modes, deadlines, capability checks and reload reservations remain explicit. | Implemented |
| R06 | Handwritten codecs | Reuse canonical codecs for Skill, Browser results, directory and preview operations. Removed redundant Desktop and Config adapters. Keep Browser routing, OAuth and other semantic projections. | Partial |
| R07 | Public PB coupling | The pilot shares compatible public messages only. The lightweight message crate keeps gRPC optional. Schema descriptions live with the proto declarations. Public JSON, Schema and TS metadata remain explicit. | Boundary retained |
| R08 | Gateway policy | Gateway, App Server, SDK and Embedded SDK own their dispatch overrides. The Gateway trait, SDK methods, Personal Agent routes and HTTP scope bindings use the shared manifest. | Implemented |
| R09 | Boxing and public exposure | prost-build loads a single descriptor set for helpers and prost/tonic. Build inputs come from the two existing proto directories. Boxing and public exposure remain explicit compatibility choices. | Partial |
| R10 | Production reduction | Count the generator, policy tables, shared helpers and checked-in SDK output. Keep required fields, managed upgrades and Personal Agent defaults. | Target open |
| R11 | Test reduction | Retain the 50,000–70,000 raw-line target with all coverage. Include test support, shared fixtures and Rust cfg(test) blocks. | Target open |
| R12 | Delivery units | The maintainer requested a single branch and the existing PR. | Accepted deviation |
| R13 | Pre-existing upward dependencies | No new dependency was added. The existing prompt, channel and talos-base edges remain. | Existing debt |
| R14 | Crate count | Both revisions have 62 workspace members. The dependency gate checks product composition. | Corrected |

### Previous checkpoint at `917a5932c`

| Source | Main raw | Main SLOC | Current raw | Current SLOC | Net raw reduction | Net SLOC reduction |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Production including tracked SDK output | 276,423 | 257,368 | 263,835 | 245,104 | 12,588 (4.55%) | 12,264 |
| Tests, fixtures and E2E | 203,584 | 189,292 | 197,331 | 183,285 | 6,253 (3.07%) | 6,007 |
| Total | 480,007 | 446,660 | 461,166 | 428,389 | 18,841 (3.93%) | 18,271 |

The test shortfall was **43,747 raw lines** against the lower bound of 50,000.
The production total includes 997 additional raw lines of checked-in SDK output
(848 SLOC). Untracked build output, configuration, lockfiles and documents are
excluded. That batch removed 776 production lines (738 SLOC) and 735 test lines
(707 SLOC), after charging shared implementation costs.

A scan of eight consecutive code lines found 3,131 repeated test lines after
whitespace normalization and 6,093 after also normalizing literals. It counts
later occurrences of matching windows with at least 90 characters, merging
overlaps. The counts include distinct assertions and omit non-local similarities.
The scan cannot establish a safe deletion budget.

That batch consolidated Service and Store setup, Kernel providers, search
requests and local CLI/HTTP fixtures. Database lifetimes, migration boundaries,
Worker recovery, cancellation, tool invocation identity and failure logs remain
case-specific. Gateway, Web and TUI already share their core fixtures. Remaining
similarities cross authentication, streaming, focus and DOM identity boundaries.

The transport and Connect macro outputs, required capabilities, control modes
and timeouts matched the previous expansion byte for byte. The 988 accessors
and 665 codec functions retained their bodies after descriptor discovery replaced
manual registration. The comparison allows declaration order to change.

### Verification at `917a5932c`

- The 206 named Rust tests in the affected test files retained their names.
  The focused runs passed 408 protocol, Kernel, Service, Store and local transport
  cases and 53 protocol and search cases. These runs overlap.
- The local Python suites passed all 10 browser fixtures and 54 runner tests.
  The disposable checkout now includes the networking helper used by lifecycle
  cleanup. The CLI comparison preserved successful and failed output and exit codes.
- `just gen-app-protocol` regenerated the same JSON Schema and TypeScript files.
  `pnpm --dir talos-app check:repo` and formatting checks passed.
- `just test --workspace --features talos-base/server` ran 2,512 tests across
  72 binaries. The first run passed 2,509 and skipped 18 ignored tests.
  The three timeouts in progress cancellation, live input and account maintenance
  all passed on a serial rerun with unchanged assertions and deadlines.
  The Store history and Kernel event projection cases passed after lint cleanup.
- `just clippy --locked --all-targets` passed.
- Real-service E2E stays with release validation. CI monitoring remains disabled.

## Workflow acceptance

[Workflow scope](design.md#workflow-reuse) · [Root plan](../../PLAN.md)

Use `917a5932c` for this batch and `dfecef7a4` for the cumulative comparison.
The previous checkpoint measured 263,835 production lines (245,104 SLOC)
and 197,331 test lines (183,285 SLOC). At that point the shortfall was 43,747
test lines to 50,000 and 54,823 to 30% of the original 203,584 test lines.
Both targets remain open. Similar source regions are investigation leads only.

| Family | Required observations |
| --- | --- |
| Worker | Local and TLS admission, status versus operation failure, permit consumption, live input, lease loss, interruption, replay, cleanup and settlement |
| Session | SQL reads and recovery at a fixed high-water mark, bounded history, partial Turns, tool companions, resets, retained notices, projection rebuild and idempotent side effects |
| Gateway | HTTP and App Server outcomes, authenticated Computer selection, Personal Agent identity and scope, SDK stream recovery, transport errors and credentials |

Use focused Nextest filters for each change. Check the complete Rust workspace
with Server features, repository and frontend suites, local Python scenarios,
formatting, protocol artifacts and product dependencies at the final checkpoint.
Record initial failures and isolated reruns. Keep release E2E separate.

### Net reductions from `917a5932c`

| Workflow | Production raw | Production SLOC | Test raw | Test SLOC | Total raw |
| --- | ---: | ---: | ---: | ---: | ---: |
| Worker execution | 202 | 210 | 265 | 279 | 467 |
| Session recovery | 453 | 445 | 514 | 525 | 967 |
| Gateway contracts | 954 | 840 | 419 | 386 | 1,373 |
| Net reduction | 1,609 | 1,495 | 1,198 | 1,190 | 2,807 |

Count each source file once. Worker includes the agent, agent-client and
talos-worker crates. Gateway includes HTTP, Gateway Core, SDK and TUI client
changes. Session includes the recording store used by HTTP tests, Prompt,
Kernel, the Kernel provider, Service and Store. Shared fixtures, macros and
test-only modules count toward the totals. All 325 named Rust tests in the
affected files retain their names in the same files.

### Cumulative change from `dfecef7a4`

| Source | Main raw | Main SLOC | Current raw | Current SLOC | Net raw reduction | Net SLOC reduction |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Production including tracked SDK output | 276,423 | 257,368 | 262,226 | 243,609 | 14,197 (5.14%) | 13,759 |
| Tests, fixtures and E2E | 203,584 | 189,292 | 196,133 | 182,095 | 7,451 (3.66%) | 7,197 |
| Total | 480,007 | 446,660 | 458,359 | 425,704 | 21,648 (4.51%) | 20,956 |

For both revisions the test file rules above also include `test_support/`,
`test-utils/`, `test_support.rs`, `test_fixtures.rs`, `*-tests.sh` and
`*.fixture.ts` or `*.fixture.tsx`. Rust syntax trees identify items gated by
`cfg(test)` or `cfg(all(test, ...))`, including their attributes. Pygments
identifies code lines per language. Each file contributes to one workflow.

The comparison counts checked-in SDK output including 997 additional raw
lines (848 SLOC), test helpers and in-file Rust test modules. SLOC excludes
comments and blank lines. Documentation, lockfiles, configuration and
untracked build artifacts are excluded.

The remaining test reduction is **42,549 raw lines** to reach 50,000 and
**53,625** to reach 30% of the original 203,584 lines. Both thresholds remain
open. Production savings count only toward the production total.

### Local validation

- Focused checks passed for all three workflows. The final Worker fixture
  extraction and SDK macro scope change passed their full package runs
  (87 Agent and 24 SDK tests).
- The two full runs of `just test --workspace --features talos-base/server`
  selected the same 2,512 tests across 72 binaries as the previous checkpoint,
  with 18 skips. The first passed 2,511. The HTTP connection test returned
  `ProviderUnavailable` with the system proxy enabled. It passed with `NO_PROXY` and
  `no_proxy` set to `127.0.0.1,localhost,::1` for the test process only.
  The second run passed 2,510, including the HTTP case. Kernel live input
  exceeded its five-second deadline and MCP OAuth found a pre-existing
  plugin in a reused process-specific temporary directory. MCP OAuth passed
  on a serial rerun. Kernel live input timed out again in that run and
  passed alone in 2.39 seconds. Assertions and deadlines were unchanged.
- `pnpm --dir talos-app ci:frontend-app` passed type checking, lint, repository
  checks, builds and 1,416 tests, with one existing skip.
- Local Python suites passed 261 tests across policy scripts, the runner,
  browser fixtures and Bench. Bench initially lacked Harbor. The rerun used
  the repository's pinned Harbor 0.25.0 in an isolated environment. Six Linux
  process tests were skipped on macOS.
- `just gen-app-protocol` left tracked artifacts unchanged. Existing ts-rs
  warnings about unsupported Serde attributes remain. Formatting, error
  contract, product dependencies and release policy checks passed.
  `just clippy --locked --all-targets` passed after moving the shared SDK
  macro to the SDK crate root.
- Real-service E2E remains a release check. CI monitoring stays disabled.
