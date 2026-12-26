# 多节点注册与跨节点协同验收

运行：`just e2e-group 17_multi_computer`。

> Default mock mode runs `02_routing`–`06_parity` with local `mockllm` and `multi_computer_auth` contract auth (leaving `01_registration`, `07_lease_expiry`, and `08_rpc_boundaries` free with `multi_computer_auth`). To run against real Cloud Auth and live model providers, run `just e2e --group 17_multi_computer --model-mode live`.

每个场景启动真实 Cloud Auth（or local contract auth under `multi_computer_auth`）、一个独立 `talos-connections`（中继与节点注册平面），以及两个完整 `talos-server` 实例（`talos-a` 与 `talos-b`），分别使用隔离的 HOME、Workspace、端口、`data/talos.db` 和日志。两个 `talos-server` 实例均通过出站 WSS Relay（`/talos/product/connect`）注册到 `talos-connections`。首个 Cloud 管理员账号仅用于完成新实例引导，业务节点与孤立校验均基于普通账号 `alice` 与 `bob`。

| 场景 | 必须观察到的行为 |
| --- | --- |
| `01_registration` | `/health` 校验、公开 `/v1/computers` 生成 UUID/颁发凭证、`GET /v1/computers` 列举可用性/健康度/系统信息、拒绝非法 `POST /v1/connections/register` 凭证、改名、启停状态切换、节点停机/重启后 WSS 重连恢复，`connections.db` 不含业务表 |
| `02_routing` | 经 `talos-connections` 的 HTTP 与 SSE 路由（`x-talos-computer`）、经 `talos-a` HTTP 网关透明跨节点路由到 `talos-b`（及反向）、双节点 `sessions` 表严格隔离 |
| `03_reliability` | `SIGSTOP` 暂停 `talos-b` 时经 `talos-connections` 路由请求明确失败而不挂死或降级到 `talos-a`，`talos-a` 继续正常执行；恢复后 `talos-b` 自动恢复可用；经中继中断活动 Turn |
| `04_collaboration` | **跨节点 Session ↔ Personal Agent 协同**：在 `talos-a` 创建标准 Session、在 `talos-b` 创建 Personal Agent（`/v1/agents`），通过 `talos-connections` 中继发送/流式投递消息并落库；反向在 `talos-b` 标准 Session 与 `talos-a` Personal Agent 间协同；严格验证 `bob` 越权隔离与 `connections.db` 零业务表 |
| `05_workspace` | `talos-a` 与 `talos-b` 各自返回独立 `userWorkspaceDir`，真实工具写入的文件严格落在本机节点目录，不跨节点泄漏，也不落在 `talos-connections` 目录 |
| `06_parity` | `talos-a` 与 `talos-b` 经 `talos-connections` 执行相同生命周期（`/v1/turns/start` -> `/v1/sessions/:id/send` -> `/history` -> `/compact` -> `/close`），响应结构与 `data/talos.db` / `data/history/` 一致 |
| `07_lease_expiry` | 短凭证租约到期后节点自动转为不可用且路由拒绝；轮换 `/v1/computers/:id/credential` 并重启节点后恢复 WSS 中继可用性 |
| `08_rpc_boundaries` | 未鉴权 401、缺少 `x-talos-computer` 400、跨用户 `bob` 访问 `alice` 电脑 403/404、未知 UUID 404、非法请求载荷返回规范 JSON 错误信封而非 500 |

前置条件见 [E2E README](../../README.md)。设置 `TALOS_MULTI_COMPUTER_KEEP_TMP=1` 可保留临时环境用于诊断；其中包含测试凭证。日志、带接收时间的 SSE 和结果保存在 `talos-e2e/reports/17_multi_computer/`。
