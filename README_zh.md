# Talos

**用 Rust 编写的开源 AI Agent 运行时。** 持久、可回放的会话，支持多种模型提供商、记忆、Skills、MCP、沙箱，以及本地 + 远程 Computer。一个运行时同时支撑 TUI、Web、Desktop 和 SDK。

[![License](https://img.shields.io/github/license/apilots/talos)](LICENSE)
[![Release](https://img.shields.io/github/v/release/apilots/talos)](https://github.com/apilots/talos/releases)
[![Stars](https://img.shields.io/github/stars/apilots/talos?style=social)](https://github.com/apilots/talos/stargazers)
[![X](https://img.shields.io/badge/X-@__talosai-black?logo=x)](https://x.com/_talosai)

[官网](https://talos.love) · [下载](https://github.com/apilots/talos/releases) · [English](README.md)

## 产品入口

| 入口 | 类型 | 用途 |
| --- | --- | --- |
| `talos` | 产品 | 使用 embedded runtime 的 TUI 和非交互式终端命令 |
| `talos-server` | 产品 | HTTP API、SSE Timeline 流和托管 Web UI 服务端 |
| Web UI | 产品界面 | 开发环境独立运行或由 `talos-server` 托管的 React UI |
| Desktop | 产品 | 由本地 app-server 支撑的 Electron shell |
| `app-server` | 内部适配器 | 供 Desktop 和协议测试使用的 JSON-RPC over stdio adapter |

## 核心能力

- Session、Turn、Project 和 Timeline 生命周期管理
- 模型无关的 Agent 执行与多 LLM Provider 支持
- 持久化记忆和有界上下文构建
- 内置工具、Skills、MCP server plugins、权限策略和沙箱执行
- 通过同一 Runtime 分发链实现父子 Subagent 协作
- Web、Desktop、TUI 和 Gateway 通过 SDK-first 入口共享领域语义
- TypeScript、Rust 和 embedded SDK 演进以能力对齐为强制契约

## 架构与工程结构

Rust 运行时负责会话、模型执行和工具权限。各客户端通过共同的 SDK 契约使用可回放的 Timeline。
Computer 的所有权决定执行和环境配置的权限。详见[系统架构](docs/architecture/ARCHITECTURE_zh.md)
和[工程结构](docs/reference/PROJECT_STRUCTURE.md)。

## 安装

运行脚本，选择 TUI、Server 或 Connections。

```bash
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh
```

也可在管道末尾使用 `sh -s -- --tui`、`sh -s -- --server` 或 `sh -s -- --connections` 直接选择。
首次添加 Computer 时，可登录 Talos Desktop，或使用 **连接 Computer** 页面生成的一次性安装码和命令。
支持 Linux AMD64/ARM64 和 Apple 芯片 Mac。详见[安装指南](deploy/install/README_zh.md)。

## 快速开始

准备 Rust、Cargo、`protoc`、Python 3.11+、Node.js 24 及 [package.json](talos-app/package.json)
中固定的 pnpm 版本，然后安装开发工具与前端依赖。

```bash
cargo install --locked just
just install-tools
just setup-git-hooks
pnpm --dir talos-app install
```

使用内置 DeepSeek 配置时，在服务端环境设置 `TALOS_LLM_DEEPSEEK_API_KEY`。
在两个终端分别启动服务端和 Web UI。

```bash
export TALOS_LLM_DEEPSEEK_API_KEY="your-api-key"
just dev-server
```

```bash
just dev-web
```

运行终端客户端：

```bash
cargo run --manifest-path talos-rs/Cargo.toml -p talos-tui --bin talos
```

## 文档

- [文档索引](docs/README_zh.md)和[开发指南](docs/development/DEVELOPMENT_zh.md)
- [部署](deploy/README_zh.md)和[发布流程](docs/development/RELEASE_zh.md)
- [贡献指南](CONTRIBUTING_zh.md)和[变更规格](spec/REGISTRY.md)

## 许可证

Talos 原创代码使用 [MIT 许可证](LICENSE)。Talos 代码归属声明见 [NOTICE](NOTICE)，
依赖许可和源码信息见 [THIRD_PARTY_NOTICES](THIRD_PARTY_NOTICES)。
