# 开发流程速查

[完整英文开发指南](DEVELOPMENT.md)

在仓库根目录准备环境。Rust 构建需要 `protoc`，仓库检查需要 Python 3.11 或更高版本。

```bash
just install-tools
just setup-git-hooks
pnpm --dir talos-app install
```

按改动范围运行 Rust 或前端检查。

```bash
just fmt-check
just test -p talos-service
pnpm --dir talos-app --filter @talos/sdk-core typecheck
pnpm --dir talos-app check:repo
```

- [CI 选检和交付验证](DEVELOPMENT.md#validation-by-delivery-stage)
- [错误处理、报告归属和回归验证](DEVELOPMENT.md#error-handling)
- [运行配置和模型接入](DEVELOPMENT.md#runtime-configuration) · [模型连接验收](DEVELOPMENT.md#model-connection-acceptance)
- [E2E](DEVELOPMENT.md#end-to-end-tests) · [生成产物](DEVELOPMENT.md#generated-artifacts) · [构建缓存](DEVELOPMENT.md#build-storage)
- [发布流程](RELEASE_zh.md) · [数据升级](../../deploy/README.md#data-upgrades)
