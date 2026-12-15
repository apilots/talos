# Talos TUI 和独立 Worker 安装

[English](README.md)

当前 TUI 和 Worker release 支持 Linux AMD64/ARM64 和 macOS Apple Silicon（ARM64）。
macOS Intel 构建与原生安装 CI 已停用。历史 Intel 产物仍可通过指定已有版本安装。

Installer 根据当前 macOS 或 Linux CPU target 选择对应组件的 release bundle，校验 release
checksum，安装不可变产品资源并启用稳定 launcher。

安装最新版 TUI（默认组件，等价于 `--component tui`）：

```bash
curl --proto '=https' --tlsv1.2 -fsSL \
  https://github.com/apilots/talos/releases/latest/download/install.sh | sh
```

登录 Talos，打开 **Computer → 连接 Computer → 生成 Worker 安装命令**。
在受信任的目标电脑上运行自己生成的命令，即可安装 Worker、向
`https://agent.talos.love` 注册并连接到当前账号。Worker 在前台运行，请保持终端打开。
按 Ctrl+C 停止，执行 `~/.local/bin/talos-worker` 可使用已保存的身份重新连接。

命令含 10 分钟内有效的一次性安装码，可能保存在终端历史中，请勿分享。
生成新命令后旧码失效。请勿执行他人提供的命令，否则对方账号将获得在这台电脑上执行任务的权限。

如果只需安装或升级 Worker，暂不注册，请执行以下命令。

```bash
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh -s -- --component worker
~/.local/bin/talos-worker --version
```

独立 Worker 默认使用 `TALOS_HOME=$HOME/.talos-worker`，显式设置的 `TALOS_HOME` 优先。
每个 Worker 应使用独立目录。注册时会拒绝覆盖已有身份，注册凭据保存在 `conf/` 下，权限为 0600。
原生包支持本机已安装的 ACP 适配器，不附带托管浏览器或第三方适配器。

安装指定版本的 TUI：

```bash
curl --proto '=https' --tlsv1.2 -fsSL \
  https://github.com/apilots/talos/releases/latest/download/install.sh \
  | sh -s -- --version 0.1.7
```

离线安装本地 release 包，无需网络或 `curl`。保留原始
`Talos-TUI-<version>-<platform>-<arch>.tar.gz` 文件名，并将该版本的
`checksums.txt` 放在同一目录：

```bash
sh install.sh --package ./Talos-TUI-0.1.12-linux-arm64.tar.gz
```

Installer 从文件名解析版本，并校验当前系统、架构、checksum 和包内资源。
若指定 `--version` 或 `TALOS_VERSION`，必须与包版本一致。本地重复安装会重新
校验输入包，并拒绝用不同内容替换已安装的同一版本。本地模式与在线模式共用
安装目录和 launcher，不改变二进制对系统库的要求。

安装指定版本或离线安装 Worker 时，添加 `--component worker` 参数。
离线包使用 `Talos-Worker-<version>-<platform>-<arch>.tar.gz` 文件名。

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
版本是幂等操作。仅安装时不会写入 `$TALOS_HOME` 或 `~/.talos`。配置升级、Runtime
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
