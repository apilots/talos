# 开发流程

[English](DEVELOPMENT.md)

> Historical translation. The [English document](DEVELOPMENT.md) owns the current
> 2026-09-07 contracts, diagrams, deployment rules and verification guidance.

仓库命令从仓库根目录运行。根 `justfile` 在 `talos-rs` 中执行 Rust 命令，并提供
共享 E2E 和生成流程入口。

## 环境准备

```bash
just install-tools
just setup-git-hooks
```

前端依赖单独管理：

```bash
pnpm --dir talos-app install
```

## 范围化验证

```bash
just fmt-check
just check -p talos-service
just test -p talos-service
just clippy -p talos-service
```

只在检查受影响 package 后使用 `just fix -p <package>`。共享层或高影响变更在范围化
验证后，可能还需要运行更广泛的检查。

前端验证从 `talos-app` 运行：

```bash
pnpm --dir talos-app lint
pnpm --dir talos-app test
pnpm --dir talos-app build
```

使用 `pnpm --dir talos-app --filter <package> <script>` 运行范围化前端检查，例如
`pnpm --dir talos-app --filter @talos/sdk-core typecheck`。

## Runtime 配置

Talos 使用 `${TALOS_HOME:-$HOME/.talos}` 作为 Runtime home。主要文件为：

```text
$TALOS_HOME/conf/talos.yaml
$TALOS_HOME/.env
$TALOS_HOME/data/talos.db
$TALOS_HOME/logs/talos.log
```

Provider secret 保存在 `.env` 中，配置引用对应的 `TALOS_LLM_*_API_KEY` 环境变量。
仓库默认配置位于 `conf/`，由 Runtime 复制或升级，不直接编辑用户 home 中的文件。

默认、dev、prod 使用同一套配置树和 ConfigStore：`common` 管时区、日志和云端客户端；
`management` 管本地/云端产品调度、渠道、消息策略、管理数据库和附件；`server` 管认证入口、
TLS、托管 Worker 部署及生命周期；`worker` 管 Harness、模型、工具、Memory、工作目录和
注册连接；`sync` 保持独立可选。Desktop/TUI 同样组装产品管理能力，Worker 执行库路径
继续内部派生。完整结构及纯一致性统一校验，外部资源按启用能力打开。

配置 API 仍复用已有语义操作和路由：模型/搜索交给目标 Worker，发送策略归产品管理，
托管部署设置归 Server。读取、保存、重载均使用新归属路径，不保留扁平字段别名。
升级在严格加载前，复用同一文件锁将旧字段迁移到新树；一致的混合配置合并，冲突明确报错。
完整校验后备份原文再原子写入，重复升级不改写；凭据占位符、模型目录、变体和有效配置保留。
无消费者的旧 introspection cache 参数清理，不改变认证协议。显式 `TALOS_CONFIG` 仍由
使用者管理，需要自行按新树转换，不会被静默改写。
完整归属、策略约束和升级约定见 [Runtime configuration](DEVELOPMENT.md#runtime-configuration)。

CI 的 Rust、Node 和 pnpm 版本统一来自 `.github/release-toolchain.env`。
`pr-e2e.yml` 负责 PR/main 调度，命名复用工作流分别展示 WebUI、Desktop、TUI、
Server 内部模块和轻量安装契约。`talos-webui.yml` 与 `talos-desktop.yml` 共享
`ci-category.yml`，各自接收对应模块计划。既有五个必需检查名保留为汇总门禁；文档和纯版本
变更跳过重型任务，policy 与汇总门禁仍正常回报。
草稿 PR 的 push 同样执行检查；同一提交转为 ready 不重复运行业务 CI。
模块和汇总 job 使用 `!cancelled()`，失败仍进入门禁，而新 push 可以取消过时执行。
清理与证据上传 step 仍可使用 `always()`。

检测器解析 Cargo/pnpm 包归属与反向依赖，每个 owner 独立选择检查，混合变更取并集；
删除和重命名前后的路径都纳入判断。Server 内部按 client、SDK、skills、MCP、tools、
actions、runtime 和 binary 选择受影响包及代表场景；公共运行时和协议变更沿消费者展开，
生成的 wire owner 同时覆盖前端消费者。未知可执行/构建输入保守扩大，运行时 Markdown
资源不能仅凭后缀当作文档跳过。

| 归属 | 托管验证 |
| --- | --- |
| WebUI（含构建配置） | Web 包检查、Computer 删除和资源页；共享 renderer 保留 Desktop 原生资源验收 |
| Desktop | Desktop 包及原生资源/Browser/MCP；媒体、preload、IPC、controller 和打包输入增加 Docker Worker 媒体验收 |
| 仅 TUI 展示 | `just check/test -p talos-tui` 与无 secrets 的 `08_tui/controlled_chat`，不选择 Server/Browser/全平台安装 |
| Server/共享运行时 | 受影响 Rust 包、公开模型/app-server/文件/沙箱/output-log 场景及相关消费者 |
| 安装脚本、打包契约、release-install 工具 | 轻量 shell/归档契约；全平台安装、容器安装和跨架构矩阵只在 release 或手动预检运行 |
| E2E 场景/helper | 拥有者场景与 harness 回归；共享 runner/fixture 保留宽范围代表场景 |

Docker Worker 的浏览器、文件、鉴权、控制链路及平台 MCP/沙箱业务验收仍在相关模块
PR 运行，发行打包检查不能替代这些场景。重型安装仅在发布前或 `release-preflight.yml`
手动预检运行；容器直接消费同次运行的 TUI 包，不安装 Rust、不创建编译卷。

所有 Linux E2E 所需二进制通过一次 `just build --locked` 编译，并以保留执行权限的压缩
artifact 交给同一 workflow run 的场景。普通产品 E2E 使用 debug；安装与发布仍验证 release。
显式提供的二进制缺失时直接失败，不临时重编。Cargo 依赖缓存先恢复，再执行 locked fetch。
二进制 artifact 在同一 workflow run 内使用固定名称，单独重跑失败 job 时可复用已经成功的
上游构建；完整重跑则覆盖该 run 的产物。产物过期后需重新运行构建。

依赖缓存不是测试证据。独立成功记录只在同一 PR、runner 镜像、架构和 UTC 日期内，完整
任务输入指纹匹配时复用。指纹包含任务命令/范围、当前合并树源码、传递依赖、manifest/锁、
fixture/资源、配置及 CI 定义；全仓格式/错误/仓库检查使用更宽的输入集。构建复用还校验
压缩包摘要。没有前缀成功匹配：证据缺失、无效、失败或取消均重跑；还须通过只读 API 确认
来源 workflow 最新 attempt 已完成且成功，API 不可用也重跑。手动 dispatch 和显式 rerun
始终重跑测试。当前 HEAD 门禁仍要求
所有被选任务成功，并在 summary 标明被复用的原 run/SHA。相关 base 输入、编译标志或
工作流变更会失效，不能只比较最后一次 push。外部模型、多机拓扑和发布验收仍按原入口执行。

每次 run/attempt 为检查记录创建新的不可变存储项。只读缓存查询在同一 ref 内，按完整输入
哈希解析出完整 key，再精确恢复并校验成功来源。后续成功记录因此可以替代被拒绝的失败来源
证据，无需覆盖旧缓存。构建归档仍按输入 key 仅保留一份并校验摘要；源码指纹跟踪文件类型
和 Git 的可执行位，不把 runner 默认读写权限差异当作代码变化。

## OpenAI 官方连接

内置 OpenAI Provider 使用 Responses。手动管理配置时，可以省略
`worker.llm.openai.protocol` 或将其设为 `responses`。自定义 Provider 可选择端点支持的协议。

默认目录包含 GPT-6.2 Astra、GPT-6.2 Sol、GPT-6.1 Terra 和 GPT-6 Luna 四个模型。
费用使用标准短上下文与 30 分钟缓存写入费率。

关闭推理时，OpenAI 官方连接为 `gpt-6-luna` 和 `gpt-6.1-terra` 显式发送 `none`。
GPT-6.2 Astra 和 Sol 要求推理。关闭这两个模型的推理设置时，Talos 省略推理强度，
由 OpenAI 使用模型默认值。参见 [OpenAI GPT-6.2 指南](https://developers.openai.com/api/docs/guides/latest-model)。

内置 OpenAI Provider 发送 `store: false`，
并请求加密推理数据供本地历史回放。Responses 函数工具使用 `strict: false`，
保留已声明的可选参数。Responses JSON 和 SSE 保留拒绝文本，纯文本达到
输出上限时报告 `length`，上游失败以错误返回。
Responses 将上游报告的缓存读取与写入映射到逐调用和回合用量字段。
Agent 会单独记录上游报告的 `reasoning_tokens`，上游的输出和总量已经包含这部分用量。
内置 OpenAI 发送已启用的推理档位时，会请求 `reasoning.summary: auto`。
上游明确给出的助手阶段会更新同一个 Agent 文本块，文本完成后到达的阶段也会生效。

官方 Responses 要求流式响应包含终止事件，并校验工具参数的最终值。

## 百炼连接

百炼 Chat Provider 解析[百炼上下文缓存](https://help.aliyun.com/zh/model-studio/context-cache)
文档中的显式缓存字段。使用业务空间专属域名时，在 `llm.bailian.base_url`
填写与 API Key 匹配的业务空间和地域地址。可查阅[百炼 Base URL 总览](https://help.aliyun.com/zh/model-studio/base-url)。

支持分档思考的 Qwen 3.8 和 Qwen 4 模型默认发送 `reasoning_effort`。
显式设置 `thinking_budget` 时使用预算模式，同时配置两者会报错。
受支持的新款 Qwen Max 和 Flash 使用 `max_completion_tokens` 表示运行时输出上限，
模型参数可显式指定 `max_tokens`。[百炼 Chat API](https://help.aliyun.com/zh/model-studio/qwen-api-via-openai-chat-completions)

## 端到端测试

```bash
just e2e-group 01_models
just e2e-group 09_app_server
```

使用能够证明变更行为的最小场景。场景职责和环境要求参见
[`talos-e2e/README_zh.md`](../../talos-e2e/README_zh.md)。

## 生成产物

修改当前 App Server 协议结构后，重新生成 schema 和 TypeScript 协议产物：

```bash
just gen-app-protocol
```

生成文件只能由其 owner generator 修改，并与源定义一起提交。

## 构建存储

```bash
just target-size
just clean-incremental
```

只有确实需要从头构建 debug artifact 时才使用 `just clean-debug`。删除整个 target
目录不是常规验证步骤。

版本化产品发布参见[发布流程](RELEASE_zh.md)。

### CI 编译产物与沙箱环境复用

共享产品构建通过 `just build --locked` 编译业务二进制，独立且并行的
共享测试构建通过 `just test-archive` 为 Server、TUI、Rust E2E 生成测试归档。各归档保留
原有包与特性选择，在同一 Cargo target 目录中复用编译结果；消费端仍通过
`just test` 运行。原生与 Docker 沙箱使用同一 Linux 测试归档，保留两套
完整业务验证；macOS 原生检查继续在原生平台编译执行。

每个二进制独立打包、保留可执行权限并校验摘要，消费端只下载声明需要的
当前运行产物。失败任务单独重跑复用同一次运行的稳定产物名；全量重跑仅由
构建生产者覆盖。缺失或损坏的指定产物直接失败，不临时编译兜底。
集成测试在运行时读取 `CARGO_BIN_EXE_<name>`，允许 Nextest 重映射归档中的
二进制位置；编译时 `env!` 会嵌入生产者目录，不能用于消费端路径解析。

`ghcr.io/apilots/talos-sandbox-base` 由 `sandbox-base.yml` 在所属文件的
main 变更或维护者手动触发时发布，PR 不获得发布权限。工具版本记录在
`.github/ci-toolchain.env`，镜像使用独立于产品发行的语义版本，例如
`talos-sandbox-base:v0.1.0@sha256:…`，版本及不可变 digest 一起记录在
`.github/sandbox-base.env`。更新流程为从经审查的 Dockerfile 和工具输入
手动触发工作流，填写新的 `vMAJOR.MINOR.PATCH`，验证匿名拉取及沙箱验收，
再通过 PR 同时更新版本与 digest。已有版本禁止覆盖；main 自动触发时验证
当前锁定版本，不重复构建。此单平台测试环境发布独立于
产品发行安装和多架构验证；Docker 沙箱消费归档时不创建新 target 卷或编译
项目及工具源码，本地无归档的独立验收仍保留原有编译入口。
运行镜像保留经过摘要校验、与发行 Rust 版本一致的 Cargo 可执行文件，供
沙箱内开发工具业务验收使用，但不包含 rustc 或源码编译工具链。
