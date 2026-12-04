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

[CI selection and operator procedures](DEVELOPMENT.md#validation-by-delivery-stage)

## OpenAI 官方连接

内置 OpenAI Provider 使用 Responses。手动管理配置时，可以省略
`llm.openai.protocol` 或将其设为 `responses`。自定义 Provider 可选择端点支持的协议。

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
