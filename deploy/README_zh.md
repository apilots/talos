# Talos 部署

[完整部署指南](README.md)

- [Server 基础 Compose](docker/talos-server/README.md#basic-webapi-profile)提供本机 Web 和 HTTP API。
- [生产部署](TALOS_CLOUD_DEPLOY.md#docker-production-on-talos-host)包含认证、TLS、Computer 注册、RPC 和实际启动验收。
- [独立 Worker Compose](docker/talos-worker/README.md)说明持久 Home、凭据和 TLS 信任。Worker 主动连接 Server。
- [Kubernetes](kubernetes/README.md)涵盖 Server、手动 Worker、托管 Talo 和本地验收。
- [数据升级](README.md#data-upgrades)说明协议与存储的升级要求。
- [终端安装](install/README_zh.md)说明系统要求、版本选择和安装路径。
