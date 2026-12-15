# Talos TUI 和独立 Worker 安装

[English](README.md)

当前 TUI 和 Worker release 支持 Linux AMD64/ARM64 和 macOS Apple Silicon（ARM64）。
macOS Intel 构建与原生安装 CI 已停用。历史 Intel 产物仍可通过指定已有版本安装。

Installer 根据当前 macOS 或 Linux CPU target 选择对应组件的 release bundle，校验 release
checksum，安装不可变产品资源并启用稳定 launcher。

以下三条命令任选一条。第一条交互选择，后两条直接安装指定组件。

```bash
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh -s -- --tui
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh -s -- --worker
```

首次安装 Worker 时，在 **Computer → 连接 Computer → 生成 Worker 安装命令** 复制安装码，
在提示时粘贴（输入隐藏）。也可以直接在受信任的电脑执行页面生成的完整命令，无需再输入。
Worker 自动连接 `https://agent.talos.love`，归属于生成安装码的账号。再次运行 `--worker` 可保留身份并升级。

一次性安装码只适用于 Talos 公网管理服务。若注册超时或被中断，请先在 Computer 列表中检查是否留下未使用的注册记录，
再重新生成安装码，在原目录重试。如果首次安装设置了 `TALOS_HOME`，升级时请传入相同的路径。

安装码 10 分钟内有效，只可使用一次。新码会使旧码失效。完整命令可能留在终端历史中。
请勿分享命令或安装码，也不要运行他人提供的命令，否则对方可在你的电脑上执行任务。

使用普通账号安装。安装完成后 Worker 立即在后台启动，关闭终端不受影响，进程退出后自动重启。

- Linux 需要正在运行的 systemd 用户管理器和 loginctl。安装器启用 linger，使用户服务开机启动并在注销后运行。若系统策略禁止该操作，请联系管理员。用 `systemctl --user status talos-worker.service` 查看状态。
- macOS 通过用户级 LaunchAgent 在登录时自动启动，注销后停止。用 `launchctl print gui/$(id -u)/love.talos.worker` 查看状态。

独立 Worker 默认使用 `TALOS_HOME=$HOME/.talos-worker`，显式设置的 `TALOS_HOME` 优先。
每个 Worker 应使用独立目录。注册时会拒绝覆盖已有身份，注册凭据保存在 `conf/` 下，权限为 0600。
原生包支持本机已安装的 ACP 适配器，不附带托管浏览器或第三方适配器。

安装指定版本的 TUI：

```bash
curl --proto '=https' --tlsv1.2 -fsSL \
  https://github.com/apilots/talos/releases/latest/download/install.sh \
  | sh -s -- --tui --version 0.1.7
```

离线安装本地 release 包，无需网络或 `curl`。保留原始
`Talos-TUI-<version>-<platform>-<arch>.tar.gz` 文件名，并将该版本的
`checksums.txt` 放在同一目录：

```bash
sh install.sh --tui --package ./Talos-TUI-0.1.12-linux-arm64.tar.gz
```

Installer 从文件名解析版本，并校验当前系统、架构、checksum 和包内资源。
若指定 `--version` 或 `TALOS_VERSION`，必须与包版本一致。本地重复安装会重新
校验输入包，并拒绝用不同内容替换已安装的同一版本。本地模式与在线模式共用
安装目录和 launcher，不改变二进制对系统库的要求。

安装指定版本或离线安装 Worker 时，将 `--tui` 换成 `--worker`。
首次注册仍需联网。离线包使用 `Talos-Worker-<version>-<platform>-<arch>.tar.gz` 文件名。

两个组件可以独立升级。Worker 使用安装根目录下的 `worker/` 子目录。默认路径：


```text
~/.local/share/talos/versions/<version>-<platform>-<arch>
~/.local/share/talos/current
~/.local/bin/talos
~/.local/share/talos/worker/versions/<version>-<platform>-<arch>
~/.local/share/talos/worker/current
~/.local/bin/talos-worker
```

使用绝对路径 `TALOS_INSTALL_ROOT` 和 `TALOS_BIN_DIR` 覆盖安装位置。重复安装同一已验证
版本是幂等操作。仅安装 TUI 时不会写入 `$TALOS_HOME` 或 `~/.talos`。配置升级、Runtime
migration、数据库、日志和 workspace 仍由 Talos 启动流程负责。

运行离线 installer 测试：

```bash
deploy/install/tests/install_test.sh
```

运行 native 和可用 Docker 验收路径：

```bash
just e2e-group 15_tui_install
```

Docker 只验证 Linux。macOS bundle 必须在原生 macOS 主机或 GitHub-hosted macOS runner 上运行。
