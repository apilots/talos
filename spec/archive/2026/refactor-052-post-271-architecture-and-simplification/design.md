# Post-271 架构升级与深度去冗余设计

- **Spec ID**：`refactor-052`
- **状态**：`implemented`
- **基线提交**：`origin/main` @ `88fe9030c`（合入 PR `#271` @ `4f10cc5cb`、PR `#285` @ `420fa779e` 与 PR `#286` @ `88fe9030c` 之后）
- **关联设计**：[代码库去冗余与样板收敛](../refactor-050-codebase-simplification/design.md)（`refactor-050`）· [Architecture upgrade](../refactor-051-architecture-upgrade/design.md)（`refactor-051`）· [Third-party Agent Providers through ACP](../feat-065-acp-harness/design.md)（`feat-065`）

---

## 1. 问题与基线复盘（Post-#271 / Post-#285）

PR `#271`（`4f10cc5cb`）已经完成了南向与北向协议骨架改造以及关键分层解耦：

- **南向协议与执行入口**：52 个一元 Worker Environment RPC 统一接入 `TalosServerService`，`common/agent-protocol` 通过 `FileDescriptorSet` 编译期代码生成淘汰了大量 1:1 搬运文件；
- **北向单源驱动与依赖治理**：`gateway_api_manifest!` 驱动了 `gateway/core`、`gateway/app-server`、`apps/sdk`、`apps/sdk-embedded` 及部分 `gateway/http`（`handler_macros.rs`）；`mock_store.rs` 清零；消除了 `Prompt` / `Client` / `Service` 的上向依赖与循环依赖；
- **Agent 分层重构（`#285`）**：将原 `crates/orchestration/{agent-api,agent-pb,agent-client,agent-protocol,run-control}` 归位至 `crates/common/*`，将 `agent/{harness,kernel,provider-kernel,store}` 与新增 `provider-{acp,codex,antigravity,pi,claude}` 归入 `crates/agent/`，Workspace Crates 由 `62` 增至 **`68`**。

但严格按 `refactor-050` 统一度量口径（源码文件 + `#[cfg(test)]` 剥离，路径变更已跨包追踪）测量 `4f10cc5cb~1` → `4f10cc5cb`（`#271`） → `88fe9030c`（最新 `main`），仍存在明显未闭环缺口：

| 度量口径 | `#271` 前（`4f10cc5cb~1`） | `#271` 合并后（`4f10cc5cb`） | 最新 `main`（`88fe9030c`） | 相对 `#271` 前净变化 | 关键现状 |
| --- | ---: | ---: | ---: | ---: | --- |
| **生产代码 Raw Lines** | 277,446 | 262,247 | 271,252 | **-6,194（-2.23%）** | `#271` 减 -15,199，`#285` 因新特性增 +9,005 |
| **生产代码 SLOC** | 254,215 | 239,465 | 247,720 | **-6,495（-2.55%）** | 模块内部与客户端净减远低于预期 |
| **测试 / E2E Raw Lines** | 204,321 | 195,025 | 200,038 | **-4,283（-2.10%）** | `#271` 减 -9,296，`#285` 增 +5,013 |
| **测试 / E2E SLOC** | 189,931 | 180,985 | 185,796 | **-4,135（-2.18%）** | `>= 1,000` 行单测文件留存 **10 个** |

未解决的核心问题聚焦为两类：
1. **结构性半成品导致反向/低效膨胀**：`ts-sdk` 生产行净增（`5,582 → 6,356`，因新增生成文件后未移除手写 HTTP `client.ts` 与重叠方法）；`talos-types` 仅 12 处 `pub use agent_pb`，`agent-protocol` 仍留有 29 个 `*pb*.rs`（2,576 行）与 2,843 行 `codegen`；`schema.rs` 尚有根响应 Schema 缺失；`#285` 新引入 6,431 行 `provider-acp` 及 `talos-worker` 逾千行测试文件 `acp_tests.rs`（1,235 行）/ `rpc_tests.rs`（1,001 行）。
2. **高 ROI 模块内部样板尚未下刀**：`common/llm/*`（8,712 生产行 / 6,257 测试行）、`action/tools`（14,487 生产行 / 10,335 测试行）、`agent/store` + `orchestration/store`（15,210 生产行 / 9,874 测试行）、`gateway/http` 剩余标准端点（3,262 生产行）、`talos-app/web`（41,407 生产行）仍保留大量机械样板。

同时，依据 `refactor-050` 对 18 条跨层业务旅程的覆盖归属裁定：**保留各独立故障窗口与断言强度的前提下，“测试代码削减 50,000–70,000 行（-30%～-35%）”属不可达的失真指标；本设计将其修订为务实、可审计的真实净削减目标：总计净减 `~5,400–8,700` 行（其中生产代码 `~3,300–5,000` 行，测试/E2E `~2,100–3,700` 行）**。

---

## 2. 目标、硬约束与非目标

### 硬约束（100% 保留）
- **Workspace 拓扑与依赖边界不变**：保持 `talos-rs/Cargo.toml` 现有 **68 个 Workspace Crates**（不合并 `common/llm/*`、不合并 `provider-{codex,antigravity,claude,pi}`），通过 `just deps-check` 与 `scripts/check_product_dependencies.py`。
- **关键运行边界不变**：模型适配器必须经 `ModelHttpRequest::send_accepted`（`talos_llm_provider::http`）发送请求，严禁绕过重试、传输与错误映射层；保留已有的 SQLite 迁移文件与升级路径。
- **前端边界与静态门禁不变**：遵守 `talos-app/web` FSD 分层，`depcruise` 0 违规、`knip` 0 死导出、Vitest 无障碍与行为断言强度不降。
- **度量零作弊**：统一计入新增 helper、宏、规则表与checked-in 生成产物，并同步报告 **Raw Lines** 与 **SLOC**。禁止通过合并行、去注释或删除独立断言分支虚降行数。

### 非目标
- 不重划产品架构 ownership（延续 `refactor-046`～`049` 与 `refactor-051` 决策）。
- 不新增第二套协议生成器或替换现有 `gateway_api_manifest!` / `FileDescriptorSet` 机制。

---

## 3. 架构升级决策（A1–A4）

### A1. 北向 HTTP Client & TS SDK 单源收口（`T2.3` 闭环 & `refactor-051` A1）
- **现状问题**：`talos-app/ts-sdk/packages/core/src/generated/gateway-client.ts`（1,026 行）已覆盖 RPC 组方法，但 [client.ts](../../talos-app/ts-sdk/packages/core/src/client.ts)（864 行）仍手写大量 `/v1/...` HTTP 方法及 155 行类型 import，`app-server.ts`（446 行）仍有 13 个 `override`；同时 `talos-app-protocol/src/schema.rs` 中仍有部分 manifest 响应未纳入 JSON Schema 导出。
- **架构决策**：
  1. 扩展 `talos-rs/crates/gateway/app-protocol/src/schema/gateway_client.rs`，随 `just gen-app-protocol` 生成标准 REST HTTP 方法绑定与请求路径描述符，使 `TalosClient` 直接复用生成方法表，仅在 `client.ts` 保留流式文件上传/下载、`file-preview`、SSE 订阅与 `forComputer` 作用域注入。
  2. 清理 `app-server.ts` 中可由生成契约默认参数覆盖的透传 `override`。
  3. 核对并补齐 `talos-app-protocol/src/schema.rs` 缺失的非 unit 响应根 Schema。

### A2. 南向 PB 契约深度复用与 Codegen 瘦身（`refactor-050` R03 / R04 / R09）
- **现状问题**：`talos-types` 当前仅 12 处 `pub use agent_pb::...`，大量纯透传只读 DTO 仍在 `talos-types` 与 `agent-pb` 两处镜像定义；`common/agent-protocol` 仍包含 29 个 `*_pb*.rs`（2,576 行）与 `codegen/` + `build.rs`（2,843 行）。
- **架构决策**：
  1. 严格维持公私隔离边界：凭证/Secrets、内部租约、运行时句柄、数据库 Row、`PathBuf` 与带强校验约束的 newtype 永久留在纯 Rust `talos-types`。
  2. 对无强本地约束且与 `agent-pb` 语义/JSON/TS 表示完全一致的纯透传 DTO，分批在 `talos-types` 中改为 `pub use agent_pb::...`（附完整 JSON/TS 等价对比测试），同步从 `agent-protocol/codegen/specs.rs`（637 行）及手写 `*_pb.rs` 中移除多余映射。
  3. 在不降低生成可读性与报错清晰度的前提下，重构 `codegen/{emit_structs,emit_oneofs,emit_fields}.rs` 内部重复生成模板。

### A3. ACP Provider 与 Worker Ingress 边界整理（`#285` 后置治理）
- **现状问题**：`#285` 合入后，`crates/agent/provider-acp`（6,431 行，含 448 行 `v1.rs`、792 行 `connection.rs`、670 行 `output.rs`）与 `crates/app/talos-worker/src/ingress/`（`acp_tests.rs` 1,235 行、`rpc_tests.rs` 1,001 行）膨胀明显。
- **架构决策**：
  1. 保持 `provider-{codex,antigravity,claude,pi}` 各自独立（20 余行启动配置 crate）。
  2. 梳理 `provider-acp` 内部 V1/V2 连接建立与事件映射的公共逻辑，抽离可与 `provider-kernel` 共享的 `AgentProvider` 合约合规测试/Mock fixture 到测试支持模块，降低 Worker ingress 巨型测试文件的重复基建。

### A4. LLM Provider 公共传输与流式管线下沉（`T3.2` 架构前置）
- **现状问题**：7 个 `common/llm/*` crate 中，6 个适配器均手写相似的 config builder、鉴权 `HeaderMap`（部分含 `.unwrap()`）、`serialize_with_parameters` + `send_accepted` 调用、以及 3 协议（Chat/Messages/Responses）响应与流解码分派；`talos-llm-provider/src/protocols/` 内 `chat.rs`（1,001 行）与 `messages/mod.rs` 各自重复 `ModelBlockStream -> ChatStream` 投影及 SSE JSON 帧读取循环。
- **架构决策**：
  1. 在 `talos-llm-provider/src/http.rs` 提供 `build_json_headers`（返回 `TalosResult<HeaderMap>` 消除 panic 风险）与 `ProviderHttpClients::send_json`（内部固定通过 `ModelHttpRequest::send_accepted` 发送，保持沙箱/重试/错误规则强制收口）。
  2. 在 `talos-llm-provider/src/protocols/` 提供 `chat_stream_from_model_blocks`、`drive_sse_json_stream` 及统一协议解码分派函数。
  3. 增加 `talos-llm-provider` `test-support` feature 托管 `MockHttpServer` 与公共 SSE collector，将通用重试（含 429 与错误投影语义）与协议边界单测收拢到 `provider`，各适配器 crate 保留端到端冒烟与厂商特有行为测试。

---

## 4. 模块内部深度去重范围（C1–C7）

| 编号 | 目标范围 | 当前规模（`origin/main`） | 核心去重设计 | 预期净删行数 |
| :---: | --- | ---: | --- | ---: |
| **C1** | `talos-rs/crates/common/llm/*` | 8,712 prod / 6,257 test | 落实 A4：config builder 宏 + `build_json_headers` + `send_json` + 流管线合并 + 共享 `test-support` 与通用重试/SSE 测试收口 | **~1,500 – 1,900** |
| **C2** | `talos-rs/crates/action/tools/src/` | 14,487 prod / 10,335 test | `subagent.rs`（402 行）6 个工具宏收口；12 个 Plain Request 切换 `schemars::JsonSchema`；`ToolBehaviorFlags` / `ToolResultPolicy` 常量预设；`CapabilitySlot<T>` 替换 `DashMap<&'static str, _>` 与 `ToolContext` setter 宏；`edit`/`read`/`output_budget` 校验与截断统一 | **~890 – 1,075** |
| **C3** | `crates/agent/store` + `crates/orchestration/store` | 15,210 prod / 9,874 test | `SqliteRowExt`（替换 225+ 处 `.try_get().map_err(...)`）；`with_write_tx` & `StorageQueryExt`；`SessionQuery` WHERE 构建器、`RowBuilder`、`sqlite_str_enum!`、游标分页；测试侧统一 `test_session_record`（不动迁移） | **~735 – 910** |
| **C4** | `talos-app/ts-sdk` + `talos-app/web` | `ts-sdk` 6,356 prod<br>`web` 41,407 prod | 落实 A1 削减 `client.ts` / `app-server.ts`；精简 [chat/api.ts](../../talos-app/web/src/features/chat/api.ts)（305 行）与 `desktop-client.ts`（321 行）纯透传；合并 `features/tracing/styles/*.css`（~1,000+ 行）共享规则；确保净负增与 `knip`/`depcruise` 全绿 | **~500 – 1,100** |
| **C5** | `talos-rs/crates/gateway/http/src/server/` | 3,262 prod / 4,272 test | 将 [computers.rs](../../talos-rs/crates/gateway/http/src/server/computers.rs)（`managed-worker` 4 action）、[misc.rs](../../talos-rs/crates/gateway/http/src/server/misc.rs)（可选 actor 端点）及 [sessions.rs](../../talos-rs/crates/gateway/http/src/server/sessions.rs) 剩余标准 JSON 端点并入 `handler_macros.rs`，保留 SSE/上传/OAuth/预览原生实现 | **~180 – 320** |
| **C6** | `common/agent-protocol` + `common/types` | `pb` 2,576 + `codegen` 2,843 | 落实 A2：扩大 `pub use agent_pb::...` 并裁减对应手写编解码与 `codegen` 模板 | **~400 – 900** |
| **C7** | Top-10 `>= 1,000` 行 `.rs` 测试 + `talos-e2e/scripts` | Top-10 单测 11,601 行；E2E scripts 15,899 行 | 收敛 `input_stream_tests.rs` (1,351)、`registry_tests.rs` (1,268)、`acp_tests.rs` (1,235)、`sandbox_e2e_tests.rs` (1,194)、`scroll_render_tests.rs` (1,143) 等公共 Fixture 与表驱动循环；整理 `talos-e2e/scripts/common.sh`（1,107 行）与 Python 公共引导逻辑（零丢断言） | **~1,200 – 2,500** |

**总预期净收益**：约 **`5,400 – 8,700` 行**（其中生产代码 **`~3,300 – 5,000` 行**）。

---

## 5. 验收门禁与风险控制

### 验收门禁
1. `just fmt-check`、`just clippy --locked --all-targets`、`just clippy-tests` 全部 0 警告通过；
2. `just deps-check` 与 `python3 scripts/check_error_contract.py`、`python3 scripts/check_spec_registry.py` 通过；
3. `just gen-app-protocol` 生成产物无未提交漂移；
4. `NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost just test --workspace --features talos-base/server` 通过（无新增 skip、无断言降级）；
5. `pnpm --dir talos-app ci:frontend-app`（`typecheck`、`lint`、`check:repo`、`depcruise`、`knip`、`vitest`、`build:checked`）全部通过；
6. `PYTHONPATH=talos-e2e/scripts python3 -m unittest discover -s talos-e2e/tests -p '*_test.py' -v` 通过；阶段收尾与发版前按需运行受影响 `just e2e` 场景；
7. 对比重构前后 `git cat-file` 度量脚本输出，核验 Raw Lines、SLOC 与各模块测试函数数不低于基线覆盖。

### 未决风险与缓解
| 风险 | 影响 | 缓解措施 |
| --- | --- | --- |
| `ts-sdk` / `web` 抽取通用 wrapper 反而出现代码行数净增 | 偏离去冗余目标 | 每个 Web/TS 单元提交前必须核对增量 Raw & SLOC 均为净负，否则放弃抽取并回退 |
| LLM 测试迁移至 `provider` 时丢失特定 429 重试或错误字段覆盖 | `fca7783a7` 等关键回归隐患 | 搬迁前逐条列出 `openai/src/request_retry_tests.rs` 与 `bailian/anthropic` 独有断言，确认 1:1 落入 `provider` 测试矩阵后再删旧用例 |
| `talos-types` 直接 `pub use agent_pb` 触发 serde tag / optional / default 序列化漂移 | 前端或 App Server 契约破坏 | 逐类型核对 `#[serde(...)]` 与 `ts-rs` 输出，改动后立即执行 `just gen-app-protocol` 与 `schema_tests` |
| `provider-acp` 涉及 V1/V2 协议兼容及子进程回收时序 | 破坏 `codex-acp` / `claude-agent-acp` 运行 | `AcpProvider` 连接协议与 `with_terminal_stop_grace` 时序仅做只读审计与去重，不改变既有进程清理契约 |
