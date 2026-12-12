# 开发流程速查

[英文指南](DEVELOPMENT.md) · [工作树与协作规则](../../AGENTS.md) · [发布流程](RELEASE_zh.md)

将 Python 3.11+ 和 `protoc` 加入 `PATH`，使用独立的 `TALOS_HOME`。在任务工作树根目录执行以下命令。

```bash
just install-tools
just setup-git-hooks
pnpm --dir talos-app install
```

按改动选择检查，将示例包名和场景换成实际验证对象。

| 改动 | 常用命令 |
| --- | --- |
| [Rust](RUST.md) | `just fmt-check`、`just test -p talos-service`（Nextest） |
| 前端 | `pnpm --dir talos-app --filter @talos/sdk-core typecheck`、`pnpm --dir talos-app check:repo` |
| [App Server 协议](DEVELOPMENT.md#generated-artifacts) | `just gen-app-protocol`，生成文件与源定义一起提交 |
| [端到端测试](../../talos-e2e/README.md) | `just e2e-case 01_models/health_and_models` |

提交 PR 前完成自测、自审和独立子代理审查（`fork_turns="none"`），在 PR 中说明验证结果和局限。UI 改动直接在对话中展示相关尺寸和主题的实测截图，不生成 HTML 报告。

[CI 选检](DEVELOPMENT.md#validation-by-delivery-stage) · [错误处理](DEVELOPMENT.md#error-handling) · [运行配置](DEVELOPMENT.md#runtime-configuration) · [模型接入](DEVELOPMENT.md#model-connection-acceptance) · [构建缓存](DEVELOPMENT.md#build-storage) · [数据升级](../../deploy/README.md#data-upgrades)
