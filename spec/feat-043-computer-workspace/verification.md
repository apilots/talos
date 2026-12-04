# feat-043 验收范围

[设计](design.md) · [场景和环境要求](../../talos-e2e/scenarios/18_computer_workspace/README.md)

- 运行 `just e2e-group 18_computer_workspace` 验证注册、路由、执行、配置、OAuth 和客户端路径。单独复查产品界面时运行 `just e2e-case 18_computer_workspace/11_product_ui`。
- 云端场景使用真实登录、隔离账号和真实产品 API。使用本地无鉴权配置验证单机路径时，账号隔离由独立场景验证。
- 验证安装产物时，将 `TALOS_E2E_DESKTOP_APP` 指向安装版可执行文件，并检查实际运行的 app-server 路径。
- 按现行 [feat-044 设计](../feat-044-talos-sync/design.md) 验证 Desktop 管理运行时和共享数据。真实跨主机验收见 [同步验收](../feat-044-talos-sync/verification.md)。

2026-10-11 的原验收在单台 Mac 上使用隔离的 Auth、Server、Worker、Electron 和 Chrome。产品 UI 最终 20 项通过。安装版 DMG 的验收早于最后一轮修复。公网部署、物理跨机和正式签名在这次验收范围之外。
