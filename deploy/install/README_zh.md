# Talos TUI、Server 与 Connections 安装

[English](README.md)

当前 TUI 与 Connections release 支持 Linux AMD64/ARM64 和 macOS Apple Silicon（ARM64），
Server release 支持 Linux AMD64/ARM64。macOS Intel 构建与原生安装 CI 已停用；历史 Intel
产物仍可通过指定已有版本安装。

Installer 根据当前 macOS 或 Linux CPU target 选择对应组件的 release bundle，校验 release
checksum，安装不可变产品资源并启用稳定 launcher。

以下命令任选一条。第一条交互选择组件，后三条直接安装指定组件：

```bash
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh -s -- --tui
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh -s -- --server
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh -s -- --connections
```

安装指定版本的 TUI：

```bash
curl --proto '=https' --tlsv1.2 -fsSL \
  https://github.com/apilots/talos/releases/latest/download/install.sh \
  | sh -s -- --tui --version 0.1.7
```

离线安装本地 release 包，无需网络或 `curl`。保留原始
`Talos-<TUI|Server|Connections>-<version>-<platform>-<arch>.tar.gz` 文件名，并将该版本的
`checksums.txt` 放在同一目录：

```bash
sh install.sh --tui --package ./Talos-TUI-0.1.12-linux-arm64.tar.gz
sh install.sh --server --package ./Talos-Server-0.1.12-linux-arm64.tar.gz
sh install.sh --connections --package ./Talos-Connections-0.1.12-linux-arm64.tar.gz
```

Installer 从文件名解析版本，并校验当前系统、架构、checksum 和包内资源。
若指定 `--version` 或 `TALOS_VERSION`，必须与包版本一致。本地重复安装会重新
校验输入包，并拒绝用不同内容替换已安装的同一版本。本地模式与在线模式共用
安装目录和 launcher，不改变二进制对系统库的要求。

TUI、Server 与 Connections 可在同一安装根目录下独立升级。默认路径：

```text
~/.local/share/talos/versions/<version>-<platform>-<arch>
~/.local/share/talos/current
~/.local/bin/talos

~/.local/share/talos/server/versions/<version>-<platform>-<arch>
~/.local/share/talos/server/current
~/.local/bin/talos-server

~/.local/share/talos/connections/versions/<version>-<platform>-<arch>
~/.local/share/talos/connections/current
~/.local/bin/talos-connections
```

使用绝对路径 `TALOS_INSTALL_ROOT` 和 `TALOS_BIN_DIR` 覆盖安装位置。重复安装同一已验证
版本是幂等操作。仅安装二进制包时不会写入 `$TALOS_HOME` 或 `~/.talos`。配置升级、Runtime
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
