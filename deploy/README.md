# Talos Deployment

[Chinese](README_zh.md)

This directory owns deployment examples for `talos-server`, `talos-connections`,
and installation assets for the released `talos` TUI, Server, and Connections
bundles.

## Layout

```text
deploy/
|-- caddy/          Caddy reverse-proxy example
|-- docker/         Docker Compose deployment
|-- install/        Release bundle installer and documentation
|-- kubernetes/     Kubernetes Server deployment
`-- nginx/          Nginx reverse-proxy example
```

## Server & Connections deployment

Use the [Talos Cloud deployment guide](TALOS_CLOUD_DEPLOY.md) to choose a
topology and locate the deployment and network instructions. The guide covers
local loopback access, `talos-connections` Relay ingress, and `talos-server`
deployment.

- `talos-connections` owns Computer registration (`/v1/connections/*`), leases,
  outbound WSS Relay (`/talos/product/connect`), Preview subdomain routing, OAuth
  callback routing, and Remote Desktop media routing.
- `talos-server` exposes HTTP APIs, the Web UI, SSE Timeline streams, and
  connects **outbound over WSS** to `talos-connections` (`connections.base_url`,
  default `https://connections.talos.love`). Reverse proxies must disable
  response buffering and compression for `/v1/sessions/*/events` so events are
  delivered incrementally.
- Talos releases publish `talos-server` and `talos-connections` images for both
  `linux/amd64` and `linux/arm64`.

The examples under `caddy/`, `nginx/`, and `docker/` are the maintained starting
points. Review authentication, TLS, persistence, resource limits, and secrets
before production use.

For Kubernetes, use the [namespaced deployment guide](kubernetes/README.md) for
`talos-server` and the local k3d profile.

Start with the [basic Server Compose profile](docker/talos-server/README.md#basic-webapi-profile).
For production, use the [Docker production profile](TALOS_CLOUD_DEPLOY.md#docker-production-on-talos-host).

## Computer identity, transport, and configuration access

`talos-connections` issues immutable node UUIDs and registration credentials.
Every registered Computer belongs to a user. Each `talos-server` or Desktop
`app-server` initiates an outbound WSS connection (`/talos/product/connect`) to
`connections.base_url` and
publishes execution capabilities only after the authenticated stream is ready. No
public inbound execution listener is required on the Computer.

Set `connections.base_url` and optional `connections.trusted_ca_file` in the
product config. Enrollment records `connections.registration` with the issuer,
node ID and protected credential file. The Desktop JSON-RPC
`DesktopComputerIdentityResponse` exposes `connectionsEndpoint` and
`connectionsTrustedCaPem`. Configuration, models and MCP operations require
the selected Computer owner.

Use the [Connections deployment unit](docker/talos-connections/README.md) for
the hosted endpoint. Its authenticated service uses `conf/talos-connections.yaml`
and `data/talos-connections.db`. Product binaries use `conf/talos.yaml`.
Plan offline conversion and verify recovery before opening older installations.
Keep previous registrations offline and enroll with the new issuer.

## Data upgrades

Check the [App Server protocol changelog](../talos-rs/crates/gateway/app-protocol/CHANGELOG.md)
for the current protocol version and upgrade backend and affected clients
together. The handshake checks protocol version.

Before SQLite upgrades, stop writers and verify a consistent SQLite backup with
restricted access. After a SQLite migration, reverting only the binary or image
is unsafe; stop writers and restore the matching old home backup,
configuration, and image digest together while the target instance is stopped.

## Terminal installation

The release bundle installer lives under [`install/`](install/README.md). It
installs product resources separately from user-owned configuration and runtime
state.

Deployment changes require a real startup or installation path check, not only
static configuration validation.
