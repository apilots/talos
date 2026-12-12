# Talos 代码库去冗余与样板收敛

- **Spec ID**：`refactor-050`
- **状态**：`draft`
- **定位**：零架构破坏的代码去冗余专项 —— **保持现有分层、现有 62 个 Workspace Crates、全部核心抽象/SPI 边界；接口随全组件同步升级**，通过「渐进式 Protobuf 融合 + 单源 API 展开 + 单模块内部去重」，专注消除影响日常可维护性的机械重复与手写搬运代码。

## 方案结构

本目录采用「总设计 + 可执行拆解」双文件结构，作为本专项重构的唯一决策与实施依据：

| 文档 | 职责范围 |
| --- | --- |
| [去冗余与样板收敛总设计](design.md) | 定量基线、保分层/保 Crate/公私隔离硬约束、目标架构、四大 Phase（含渐进式 PB 融合）与全局验收标准 |
| [可执行实施手册](execution-plan.md) | 15 个 PR 级可执行任务单元（`T1.1`–`T4.1`）、前置依赖、精确路径、命令级验证与行数追踪规范 |

## 背景与定量基线

基于当前仓库工作区的源码统计（排除文档、配置与锁文件，按代码文件与 `#[cfg(test)]` 剥离口径计量）：

| 区域 | 生产代码行数 | 测试 / 测试工具 / E2E / Bench 行数 | 合计 | 说明 |
| --- | ---: | ---: | ---: | --- |
| `talos-rs`（62 个 Workspace Crates） | ~210,943 | ~136,394 | ~347,337 | 已将 `apps/tui/src/test_support` 与 `apps/app-server-test-client` 归入测试口径 |
| `talos-app`（`web` + `ts-sdk` + `desktop`） | ~51,862 | ~29,213 | ~81,075 | 含 `ts-sdk` 生成代码约 1.5k 行 |
| 其余（`conf/migrations`、`deploy`、`scripts`、`talos-e2e`、`talos-bench` 等） | ~19,095 | ~63,815 | ~82,910 | `talos-e2e`、`talos-bench` 及脚本测试计入测试/验证口径 |
| **全仓代码合计** | **~281,900** | **~229,422** | **~511,322** | 生产代码占比 **55.1%** |

> 注：以上统计涵盖当前工作区磁盘上可见的源码文件。各 Phase 实施前以 `execution-plan.md` 定义的 `git ls-files` 统一度量脚本输出为唯一结算基线。

定量诊断显示，现有分层与 62 个 crate 的粒度合理，真正拉低日常迭代效率、造成「改一个字段/接口要动六七处」的痛点集中在**机械性样板代码**：

1. **南向 PB 契约规范但手写转换层极其臃肿**：
   - `talos-rs/crates/orchestration/agent-pb/proto/` 下 15 个 `.proto` 文件（共 **545 个 `message`、84 个 `enum`、68 个 `oneof`、93 个 `rpc`**）本身已高度规范化，统一归属 `package talos.agent.v1`，采用 `proto3`、各枚举自身的零值语义、`optional` 以及 `connection.proto` 的双向复用信封帧（`NodeToControlFrame ⇄ ControlToNodeFrame`）。
   - 但结构组织上存在明显横向冗余：`NodeAuth auth = ...` 在各请求里重复定义了 **80 处**，`oneof result { ... Failure failure = ...; }` 在各响应里重复定义了 **83 处**（产生 **160+ 个纯信封包装 message**）；原 `types.proto`（521 行、91 messages、32 enums）混合堆放了跨领域共享结构，而 `environment.proto` 单文件 `import` 了 10 个 proto 并塞入 143 个 message，职责边界不清。
   - 同时 `talos-rs/crates/orchestration/agent-pb/build.rs` 已设置 `.build_transport(false)`，客户端自行创建 channel；6 个文件中的 v1 RPC 声明用于生成客户端和服务端接口，直接 gRPC 与反向 Connect 均在使用；`talos-rs/crates/orchestration/agent-protocol/src/` 下更积累了 **49 个文件、10,512 行**手写 `*_pb*`（696 个函数，含 54 处 `.map(|value| -> TalosResult<_> { Ok(value) }).transpose()?` 恒等空转，真正包含业务校验逻辑的仅 **43 处**）。此外，纯透传公开 DTO 在 `talos-types` 与 `agent-pb` 两边镜像维护。
2. **北向 110+ 产品 API 跨 6 处重复手写**：同一套产品方法在 `gateway/app-protocol/src/{client_method,requests,request_routing,schema}.rs`、`gateway/core/src/{gateway,gateway_service}.rs`、`gateway/app-server/src/application/dispatch.rs`、`apps/sdk/src/app_server/gateway.rs`、`apps/sdk-embedded/src/gateway.rs`、`gateway/http/src/server/*.rs` 以及 `talos-app/ts-sdk/packages/core/src/{client,app-server}.ts` 之间重复手抄。
3. **单模块内部样板未收敛**：`orchestration/store` 维护多份 `mock_store` 与手写 SQL 行映射、`infra/config` 重复字段校验、`action/tools` 重复参数/权限/输出预算包装、`common/llm` 各 OpenAI-compatible 供应商 crate 重复请求流式代码、`apps/tui` 的 3 个 Picker 存在重复实现、`talos-app/web` 表单/列表/Tracing CSS 存在重复。
4. **测试与 E2E 脚手架冗余**：多个单测文件超过 1,000 行且手工构造大量重复上下文；`talos-e2e/scripts` 存在大量跨场景复制的 Bash 轮询/启动函数。

## 目标、硬约束与非目标

### 量化与可维护性目标

1. **核心维护目标**：
   - 新增或调整南向 Worker RPC / 公共字段：摆脱手工逐字段 `encode_*`/`decode_*` 搬运（编译期自动生成），并为未来 **Go / Python / TypeScript 等多语言 Worker** 提供同一版本共用的 Protobuf 契约。
   - 新增或调整北向产品 API：改动面从当前 **6–8 个文件**收敛至 **1–2 处声明 + 业务逻辑**。
2. **生产代码净变化**：按阶段报告实测净删行数和比例，计入新增生成器、规则表及协议分发代码。待试点建立基线后更新全仓预估。
3. **测试与 E2E 冗余同步收敛 30%–35%**：在覆盖分支矩阵零丢失的前提下，压减 **5.0 万–7.0 万行**测试样板。

### 硬约束（100% 保持不变）

- **现有分层、Crate 数量与核心抽象零破坏**：
  - **不改动**现有分层拓扑（`common` / `infra` / `perception` / `cognition` / `action` / `orchestration` / `gateway` / `app` / `apps` / `bin`）与 `scripts/check_product_dependencies.py` 的单向依赖边界。
  - **不合并**现有 62 个 Workspace Crates（保留 `talos-agent-provider-kernel`、`talos-sandbox-spi`、`talos-llm-*`、`talos-sdk`、`talos-sdk-embedded`、`agent-pb`、`agent-protocol` 等全部 crate 的独立编译边界）。
  - **不拆除**现有核心 SPI 与多态/解耦 trait。
- **全组件同步升级**：Server、Worker、SDK、CLI、Web 和 Desktop 随同一版本交付。每个接口变更在同一 PR 中更新定义、实现、全部调用方和生成物。
  - 南向 Protobuf、北向 HTTP/SSE、JSON-RPC、SDK 签名和 CLI 参数均可随版本调整。验收使用同一提交构建的组件，覆盖产品行为、鉴权、错误与流式语义。
  - 持久化数据沿用既有 SQLite 迁移和 `talos-upgrade` 历史升级路径。
- **公私对象严格分层与 `talos-types` 定位升级**：
  - **底层私有对象**（凭证/Secrets、内部租约、运行态句柄、DB Row、带强本地约束的类型如 `PathBuf`/内部状态机）**保持纯 Rust 隔离，绝不进入 `.proto`**。
  - **跨层/对外暴露的公开契约对象**按域渐进收敛为 `.proto` 单一真源；上层聚合对象通过**组合嵌套**直接复用底层公开 PB 对象，消除字段复制。
  - **`talos-types` 不被淘汰，而是依赖 PB library 升级为「领域增强与易用性封装层」**：在保持 `agent-pb`（纯 PB 消息定义，默认仅依赖轻量 `prost`，将 `tonic` 隔离到可选 `grpc` feature）← `talos-types` ← 上层业务这一纯净单向依赖下，`talos-types` 对纯透传公开域直接 `pub use` PB 结构，同时统一承载扩展 Trait 公共方法（如 `priority()`、展示/构造器辅助）与必要的强类型局部转换（如 `String` ⇄ `PathBuf`、newtype ID、`From`/`TryFrom`）。
- **工程质量零妥协**：严禁通过关闭 `rustfmt`、压扁换行、删除有效测试或放松 `clippy` 来虚降行数；`just fmt-check`、`just clippy`、`just clippy-tests`、`just deps-check` 与 Git hooks 全程启用。

### 非目标

- 不合并 crate、不重划模块归属、不改写 `refactor-046` 与 `refactor-047` 确立的架构与 ownership 边界。
- 不裁剪任何产品功能或客户端形态，不更换主语言。

## 目标架构与四大工作流总览

### 重构前后对比（现有分层、62 个 Crate 与同版协议）

```text
[重构前：分层合理，但南向手写 10.5k *_pb* + 北向手抄 6 遍]
Web / Desktop / TUI / SDK (62 Crates)
   ├──> apps/sdk & sdk-embedded / ts-sdk / gateway/http / dispatch / gateway/core (手抄 ~110 API × 6)
   └──> service -> agent-api / agent-client
                       └──> [agent-protocol 10.5k 手写 *_pb*] <-> [agent-pb: 15 .proto + 93 分散 service rpc]
                       └──> agent/src/rpc*.rs (手写分发)

[重构后：分层与 62 Crates 不变，南向渐进式 PB 融合 + 北向单源展开]
Web / Desktop / TUI / SDK (完全相同的 62 Crates 与分层)
   └──> talos-app-protocol (唯一 gateway_api_manifest! 清单)
          ├──[宏展开]────> gateway/core + gateway/app-server (dispatch) + apps/sdk + apps/sdk-embedded
          ├──[代码生成]──> talos-app/ts-sdk 强类型方法 + app-protocol.ts (+ Phase 1B PB 对齐域)
          └──[薄路由宏]──> gateway/http (同步更新 REST/SSE 调用方)
                 └──> service -> agent-api / agent-client (方法映射与描述符共同生成调用)
                                     ├──> talos-types (依赖 PB library，承载 pub use 复用 + 扩展方法 + 局部转换)
                                     └──> agent-protocol:
                                            [1A] FileDescriptorSet 编译期生成双向映射 + validate_* 钩子
                                            [1B] 消除 talos-types 纯镜像重复（私有对象留纯 Rust）
                                            └──> agent-pb (默认纯 prost，grpc 放可选 feature):
                                                   [1A] 保留直接 gRPC 与反向 Connect + prost_helpers (AnyPB) + 同版互通测试
                                                   [1B] 两层结构拆分 (proto/common/ + 按域划分的业务 proto + talos.proto 二级信封)
                                                        └──> Rust Worker / 未来 Go·Python·TS Worker
```

### 四大工作流总览

| 阶段 | 工作流名称 | 核心手段（不改分层/不合 Crate/同版互通） | 预计净删（生产行） | 依赖关系 | 风险等级 |
| --- | --- | --- | ---: | --- | --- |
| **Phase 1A** | 南向 PB 自动化与直接/反向调用 | `prost_helpers` + `FileDescriptorSet` 编译期生成映射 + 显式方法映射 + Worker 能力声明/描述符与互通门禁 | **按双路径实测** | 无（独立优先） | 低中 |
| **Phase 1B** | 领域拆分、二级信封与 `talos-types` 依赖 PB 复用 | `proto/common/` + 按域划分的业务 proto + `talos.proto` 二级信封；`talos-types` 依赖 `agent-pb` 做 `pub use` + 扩展方法/转换 | 按迁移后源码实测 | 1A 完成后按域试点 | 中 |
| **Phase 2** | 北向 110+ API 单源宏展开与 TS 生成 | `gateway_api_manifest!` 展开 `gateway/*`/`sdk`/`sdk-embedded` + 生成 TS SDK 方法 | **0.9 万–1.4 万** | 无（可与 P1 并行） | 中 |
| **Phase 3** | 单模块内部局部去重 | `store` 去 `mock_store`+SQL helper、`config` 校验宏化、`llm` 公共兼容模板、`tools` 包装、`tui` 合并 Picker/Render 样板、`web` 表单/CSS | 按生产代码实测 | P2（TS SDK 生成后推进 Web） | 低中 |
| **Phase 4** | 测试与 E2E 样板收敛 | 共享 Fixture Builder、表驱动改造 >1,000 行测试文件、收敛 `talos-e2e/scripts` 公共库 | **（另删 5.0 万–7.0 万测试行）** | 随 P1–P3 同步或紧随其后 | 低 |
| **合计** | **零架构破坏净收敛** | **保留 62 crates、分层、SPI 与 PB 多语言契约** | 汇总各阶段实测值 | 15 个独立 PR 渐进合入 | 低中 |

---

## 四大 Phase 详细技术设计

### Phase 1：渐进式 PB 融合方案（面向多语言 Worker + 零手写翻译）

#### 阶段 1A：直接与反向调用与映射生成

1. **同步迁移直接 gRPC 与反向 Connect**。以现有服务注册和客户端调用为清单，逐方法更新两端及注册、建连流程，随后删除已替代的 RPC 声明。验证两条路径上的鉴权、超时、取消、流控与心跳。
2. **引入 `prost_helpers` 派生增强（借鉴 HetuDB / RisingWave `AnyPB` 思路）**：
   - 在工具层提供轻量 `prost_helpers` 派生宏，通过 `agent-pb/build.rs` `.type_attribute` 自动为生成消息派生类型安全的 `get_<field>()` / `take_<field>()` / `get_<oneof>()` 访问器，替代满屏手写的 `.ok_or_else(invalid)?`。
3. **`FileDescriptorSet` 编译期自动生成双向映射（预计直接砍掉 ~8,500–9,500 行）**：
   - `agent-pb/build.rs` 通过 `prost_build::Config::file_descriptor_set_path` 产出 `descriptor.bin` 并导出给下游构建期读取。
   - `agent-protocol` 通过 ~350 行 `build.rs` 代码生成器 + 一份极简声明式规则表（处理少量字段改名、newtype 包装如 `MarketplaceSourceId(String)` 与自定义校验钩子）自动生成同构类型转换：
     - **枚举**：按每个字段现有解码器处理缺省、零值和未知数值。例如，缺省的 `ReasoningReplay` 解码为 `ProtocolDefault`，`NodeMode` 的 `UNSPECIFIED` 仍返回错误。
     - **545 个 `message` 与 68 个 `oneof`**：自动生成字段、`Option<T>`、`Vec<T>` 映射，彻底消灭 54 处无意义 `.map(|value| -> TalosResult<_> { Ok(value) }).transpose()?` 恒等空转；
     - **显式业务校验钩子**：仅全仓 **43 处**含业务规则校验（如 `node_pb.rs` 非空/重复检查）保留为手写 `validate_*` 函数，由生成代码在转换边界自动调用；
     - **零反向依赖**：`talos-types` 无需贴任何 `#[derive(...)]` 属性，严格保持 `agent-protocol` → (`talos-types`, `agent-pb`) 单向依赖。
4. **信封驱动 `agent-client` / `agent/src/rpc*` 自动路由**：
   - 以现有方法映射为源，逐项记录直接 gRPC 方法、请求与响应变体、流式方向、`RequestMode` 和超时策略（含随请求计算的超时）。用描述符校验类型与流式签名，再生成客户端包装和 Worker 分发。多个方法可共享同一响应变体，保留各方法原有的 tracing 标签。
5. **面向未来多语言 Worker 的契约规范化**：
   - Worker 通过 `capabilities` 声明其实现的模块，Server 据此为异构 Worker 分派调用。
   - 对本次提交的描述符执行 lint、生成绑定并编译两端，验证同版 Server 和 Worker 完成注册、建连和业务调用。

#### 阶段 1B：`.proto` 共享层拆出 + 统一信封演进 + `talos-types` 依赖 PB 复用

1A 建立方法映射后，在同一套协议定义中按域切换到二级信封。

1. **`.proto` 去中间层拆分与共享结构复用（仅保留 `common/` + 按域划分的业务 proto，严禁跨文件重复定义）**：
   - 借鉴 TiKV / RisingWave / HetuDB 的扁平简洁惯例，不额外套 `domain/` 中间目录，直接按「底层共享 `common/` → 根目录业务模块 proto → 顶层 `talos.proto`/`connection.proto`」严格单向 `import` 组织：
     ```text
     proto/
     ├── common/                     # 底层共享层（零向上 import，所有业务 proto 直接复用）
     │   ├── error.proto             # ErrorCode, Failure
     │   ├── auth.proto              # NodeAuth, RequestHeader, ResponseHeader, Capability
     │   ├── primitives.proto        # Empty, PageCursor, TimeRange, AttachmentRef, ResourceRef
     │   └── execution_types.proto   # 跨模块共享的 MessageRole, ExecutionEvent, SessionRef
     ├── node.proto                  # 业务模块（仅 import common/*）
     ├── harness.proto               # HarnessCommand / HarnessReply
     ├── fs.proto                    # FsCommand / FsReply
     ├── plugins.proto               # PluginCommand / PluginReply
     ├── skills.proto                # SkillCommand / SkillReply
     ├── browser.proto               # BrowserCommand / BrowserReply
     ├── config.proto                # ConfigCommand / ConfigReply
     ├── memory.proto                # MemoryCommand / MemoryReply
     ├── automation.proto            # AutomationCommand / AutomationReply
     ├── desktop.proto               # DesktopCommand / DesktopReply
     ├── resources.proto             # ResourceCommand / ResourceReply
     ├── talos.proto                 # 顶层入口：TalosServerService { SubmitRequest / Connect } + TalosRequest / TalosResponse
     └── connection.proto            # 双向复用帧：NodeToControlFrame / ControlToNodeFrame
     ```
   - **二级信封**：将试点域的认证上下文收敛到请求头，按模块分组命令，统一返回业务失败。同步切换发送端、接收端与授权检查，验证成功、认证拒绝和业务失败后删除已替代的消息、包装及编解码。
2. **前置门槛：JSON / TypeScript 契约 100% 对齐与依赖解耦**：
   - **轻量 `agent-pb`**：将 `tonic` 相关代码从 `agent-pb` 默认依赖拆至可选 `grpc` feature，使 `agent-pb` 默认仅依赖 `prost`（+ `serde`/`schemars`/`ts-rs` 派生），成为零重依赖、零 workspace 依赖的基础 PB 库，供 `talos-types` 无环直接依赖。
   - **JSON / TS 对齐**：根据当前契约生成 `TS` 和 `JsonSchema`，用同版服务返回的 JSON 验证 SDK 的枚举和 tagged union 解码，并更新受影响的前端调用。
3. **`talos-types` 依赖 PB library 的分层复用方案（公私严格隔离）**：
   - **`talos-types` 定位为 Rust 侧领域增强与转换层（而非淘汰）**：
     1. **公开透传结构直接 `pub use`**：首批试点域（`skills.proto`、`browser.proto`、`plugins.proto`、`automation.proto` 等）的纯透传结构直接由 `talos-types` `pub use agent_pb::...`，删除原手抄镜像结构体及 `1A` 映射代码，上层响应对象直接组合嵌套底层 PB 结构；
     2. **公共方法与扩展 Trait 沉淀**：为 PB 生成结构在 `talos-types` 内补充人体工学方法（如 `SkillScopeExt::priority()`、`source_hint()`、便捷 `new()`/校验/格式化辅助），解决 `prost` 生成结构体不便直接携带丰富业务方法的问题；
     3. **局部强类型转换集中收口**：涉及 `String` ⇄ `PathBuf`、newtype ID（如 `MarketplaceSourceId`）或校验转换的辅助方法，直接在 `talos-types` 内实现标准 `From`/`TryFrom`/helper（拥有本地包装类型即不受 orphan rule 限制）；
     4. **永久私有隔离**：`node` 凭证与 Secrets、本地租约、文件句柄、数据库行模型以及 `agent-kernel` 内部执行态，**永久保持在 `talos-types` / 业务 crate 的纯 Rust 私有对象中**，绝不进入 `.proto`。

---

### Phase 2：北向 110+ API 单源宏展开与 TS SDK 自动生成

1. **`talos-app-protocol` 提供唯一 API 清单宏 `gateway_api_manifest!`**（X-Macro 模式）：
   - 每个产品 API 在清单中声明一次：`method`、Rust 方法名、`Req`、`Resp`、`RoutePolicy`、`Mode`（Unary/Stream/Special）。
   - `app-protocol` 用它展开 `ClientMethod`、`RequestRouting`、`Schema` 导出清单与 JSON-RPC 请求解码。
   - `gateway/core` 用回调宏展开 `Gateway` trait（传递调用方的 `Actor` 上下文）及 `ServiceGateway` 默认透传 impl（特例方法通过 `overrides` 保留）。
   - `gateway/app-server` 用回调宏生成 `dispatch_request` 路由表，消除 `dispatch.rs` 732 行巨型 `match`。
   - `apps/sdk` 与 `apps/sdk-embedded` 保留各自独立 crate 与边界，内部各自调用宏一次性展开 110+ `GatewayClient` 方法（`sdk-embedded` 延续其现有 `overrides`）。
2. **扩展 `just gen-app-protocol` 生成 TS SDK 方法层**：
   - 保留 `talos-app/ts-sdk` 包结构，同步迁移使用变更签名的调用方。由 `generate_app_protocol_artifacts` 同步生成 `generated/gateway-client.ts`（含全部 110+ 方法强类型调用封装）。
   - `client.ts` 与 `app-server.ts` 仅保留传输建立、重连、事件订阅与浏览器/Desktop 适配。
3. **`gateway/http` 标准端点薄宏化**：
   - 在 `gateway/http` 内部抽取标准 JSON 端点绑定宏，统一 `Actor` 提取、路由选路与错误映射；文件上传/下载流、预览（`file_preview.rs`）、SSE（`events.rs`）与 OAuth 保持原生实现，同步更新使用变更路由或响应类型的调用方。

---

### Phase 3：单模块内部局部去重（严禁跨层合并 Crate）

所有工作严格限定在各自 crate 或前端 feature 内部，**不跨越 crate 边界挪动职责，不减少 crate 数量**：

1. **`talos-rs/crates/orchestration/store` 内部去重（预计净删 2,000–3,500 行）**：
   - 用基于 `sqlx` SQLite `:memory:`（执行真实迁移脚本）的 `TestSqliteStore` 替代手写 `session/mock_store.rs`（199 行）、`project/mock_store.rs`（92 行）、`profile/mock_store.rs`（84 行）及独立纯内存重复实现；抽取通用 SQLite Row 映射、JSON 列编解码与分页查询 helper。
2. **`talos-rs/crates/infra/config` 与 `common/llm` 内部去重（预计净删 2,300–4,000 行）**：
   - `infra/config`：将 `validate.rs`（597 行）与 `domains/*.rs` 中的重复字段校验与环境变量覆盖收拢为声明式校验规则宏，完整保留 `upgrade.rs` 行为；
   - `common/llm`：保留 `anthropic` / `bailian` / `deepseek` / `openrouter` / `ollama` / `openai` 各自独立 crate，将可共用的 OpenAI-compatible 请求构造、header 注入与 SSE 流式解析模板沉淀至 `talos-llm-provider` 供各子 crate 复用。
3. **`talos-rs/crates/action/tools` 内部去重（预计净删 2,000–3,500 行）**：
   - 抽取统一工具 handler 包装与宏，收拢重复的 JSON Schema 参数解析、Workspace 路径权限检查、`output_budget` 截断与错误映射。
4. **`talos-rs/apps/tui` 内部去重**：
   - 抽取统一 `FilterablePicker<T>` 复用三个 Picker 的共有逻辑，合并 `render/` 与 `render_runtime/` 的重复排版。现有 `src/test_support/` 已受 `#[cfg(test)]` 保护，基线已计入测试代码。
5. **`talos-app/web` 内部去重（预计净删 5,000–8,000 生产行）**：
   - 保持现有 FSD 分层不变；在 `features/settings/` 与 `features/computers/` 抽取配置驱动表单与通用列表面板；依托 Phase 2 生成的 TS SDK 方法移除 `features/chat/` 与 `shared/` 中的二次 API wrapper；合并 `features/tracing/styles/*.css` 重复样式至共享 tokens。

---

### Phase 4：测试与 E2E 样板收敛（覆盖率零下降）

1. **Rust 超大测试文件表驱动重构**：针对全仓 20+ 个超过 1,000 行的测试文件（`scroll_render_tests.rs`、`input_stream_tests.rs`、`registry_tests.rs`、`tool_loop_tests.rs`、`stream_tests.rs`、`runtime_tests.rs` 等），抽取公共测试构建器（Fixture Builder）并将输入变体改写为表驱动循环；重构前记录用例输入矩阵，核对断言条目数 ≥ 重构前。
2. **`talos-e2e/scripts` 公共库收敛**：将 `talos-e2e/scripts/`（16k+ 行 Shell）中重复的进程启动、等待轮询、JSON 断言与清理逻辑收拢至公共辅助脚本。

---

## Workflow reuse

The three workflows below connect the Phase 2 contract work and the Phase 4
test reduction. Share typed values and execution steps within their owning
layers. Consumers retain independent expected results and observable behavior.

* **Worker execution.** Share the admission path between the local client and
  TLS RPC. Keep preflight status separate from an admitted operation's result.
  Run and compaction share lifecycle resources while their inputs, effects and
  terminal facts remain distinct. A replay must preserve the original identity.
* **Session recovery.** Store attaches persistence metadata to typed events.
  Service owns public event IDs and pagination. A product notice advances the
  Timeline cursor independently of the canonical Agent sequence. Prompt
  assembly consumes projected content directly. The Kernel retains the
  contiguous source coverage needed for partial Turns and memory compaction.
* **Gateway contracts.** Use the existing manifest for method signatures and
  typed Computer binding. Keep endpoint-specific authorization, authentication
  updates, subscriptions, binary transfers and fallback behavior in the
  consumers. HTTP and App Server cases can share a business request and
  expected result while exercising the actual transport adapters.

No new dependency edges, schema migrations or public wire changes are in
scope. Keep independent state for mutating cases. Count new helpers and
generated source against the [acceptance totals](execution-plan.md#workflow-acceptance).

## 风险控制、度量口径与全局验收标准

### 风险矩阵与缓解措施

| 风险 | 影响 | 缓解措施 |
| --- | --- | --- |
| `FileDescriptorSet` 编译期生成代码调试难度增加 | 定位编解码或校验问题不直观 | 生成代码输出格式化到 `OUT_DIR` 固定可读文件，业务校验全部留在显式 `validate_*` 普通 Rust 函数中 |
| JSON 枚举或 `oneof` 表示与 SDK 解码逻辑不一致 | 同版客户端读错响应 | 用服务端序列化的样本驱动 SDK 解码测试，检查各个变体 |
| Worker 与 Server 有一侧遗漏接口迁移 | 注册、建连或业务调用失败 | 编译两端生成物，执行同版直接调用与反向连接测试 |
| 声明式宏过重影响 Rust 报错可读性 | 排障体验变差 | 清单宏采用极简 X-Macro（只生成薄转发与 enum，不写复杂嵌套 proc-macro） |
| 大规模测试表驱动化意外丢失边缘断言 | 回归漏测 | 重构前后比对测试用例输入矩阵（断言覆盖矩阵只增不减） |

### 全局验收门禁

每完成一个 Phase（及全部任务合入后），必须全部通过以下全量门禁：

1. **格式与静态检查**：`just fmt-check`、`just clippy`、`just clippy-tests`
2. **依赖与架构边界**：`just deps-check`（原白名单规则无需放宽，一次通过）
3. **契约与生成一致性**：通过当前描述符 lint 和同版互通测试。`just gen-app-protocol` 重跑结果与本次提交的生成物一致。
4. **全量单元测试与集成测试**：`just test`（Nextest 全量通过，无 skipped/relaxed 断言）
5. **前端全量校验**：`pnpm --dir talos-app check:repo`
6. **端到端验证**：`just e2e` 全场景通过
7. **量化验证**：按实施手册的统一口径报告生产与测试代码的实际净变化，并核对测试样板收敛目标 **30%–35%**。
