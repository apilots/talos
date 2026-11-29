# Talos deployment

[Chinese](README_zh.md)

This directory owns deployment examples for `talos-server`, the standalone
`talos-worker`, and installation assets for the released `talos` terminal bundle.

## Configuration and image versions

Runtime configuration must come from the same release as its selected image.
The examples in this checkout use the `common / management / server / worker / sync`
tree and require an image whose packaged template contains `management:`.
The existing `v0.1.18` pins use the earlier flat schema: use that image's own
`/opt/talos/conf/talos.yaml` and the deployment instructions from its release,
rather than copying this checkout's owned-tree examples into its persistent Home.
Basic Compose startup already uses the selected image's packaged template.
Select a compatible published release before applying these production/Worker
examples; there is no schema translation or backwards alias in runtime readers.
The published-image smoke similarly uses its image's matching template.

## Layout

```text
deploy/
|-- caddy/          Caddy reverse-proxy example
|-- docker/         Docker Compose deployment
|-- install/        TUI release installer and documentation
|-- kubernetes/     Kubernetes Server and Worker deployment
`-- nginx/          Nginx reverse-proxy example
```

## Server deployment

Use the [Talos Cloud deployment guide](TALOS_CLOUD_DEPLOY.md) to choose a
Runtime and locate the deployment and network instructions. The guide covers
local loopback access and public Server ingress.

`talos-server` exposes HTTP APIs, the Web UI, and SSE Timeline streams. Reverse
proxies must disable response buffering and compression for
`/v1/sessions/*/events` so events are delivered incrementally.

Deploy standalone Workers with the dedicated `ghcr.io/apilots/talos-worker`
image, which uses outbound Connect and does not inherit the Server HTTP
healthcheck. Supply its persistent home, node UUID/credential and TLS trust as
described in the [Worker Compose example](docker/talos-worker/README.md) and
[Worker image guide](../build/worker/README.md). Talos releases
publish Server and Worker images for both `linux/amd64` and `linux/arm64`.

The examples under `caddy/`, `nginx/`, and `docker/` are the maintained starting
points. Review authentication, TLS, persistence, resource limits, and secrets
before production use.

For Kubernetes, use the [namespaced deployment guide](kubernetes/README.md)
for Server, manually registered Worker, managed Talo and the local k3d profile.

Start the Docker Compose example after setting a provider key in its `.env`:

```bash
cd deploy/docker/talos-server
cp .env.example .env
docker compose up -d
curl http://127.0.0.1:8080/health
```

Before using the example, select an image version matching your SDK/UI and data
format. The Compose sample's pinned release is not a promise that every current
source-tree capability exists in that image.

For Computer registration and RPC at `agent.talos.love`, use the
[Docker production profile](TALOS_CLOUD_DEPLOY.md#docker-production-on-talos-host).
The general example above serves Web and HTTP API on loopback.

## Computer identity, transport and configuration access

One central Talos Server issues immutable node UUIDs and registration credentials.
Every registered Computer belongs to a user, including embedded and standalone
Workers. Administrator directory access does not grant product execution access
to another user's Computer. The first administrator to sign in claims the Server's
embedded Worker; later logins preserve that personal owner, independently of
subsequent administrator role changes. It uses `direct` gRPC Connect on the
existing Server TLS endpoint, and private loopback for its own local calls.

Worker connection policy uses `worker.registration.transport` with exactly two
values. `outbound` (the default) selects WSS; `direct` selects TLS gRPC Connect.
Both register and open a Worker-initiated bidirectional task/event stream to
`control_plane_endpoint`. The Server accepts both on its existing TLS listener
and publishes execution capabilities only after the authenticated stream is ready.
A Computer's directory `endpoint` and container packaging do not select transport.
Neither carrier requires a reachable Worker listener. Transport is independent
of Computer ownership and managed Talo Runtime selection.

Configuration, models and MCP operations authorize the selected Computer owner.
Authentication remains controlled by `server.gateway.auth`; Sync preferences remain
independent of registration and local execution.

Managed `$TALOS_HOME/conf/talos.yaml` is normalized against the bundled template
before loading, with a backup before changes. Obsolete mode keys are removed;
node identity and credentials are preserved. Obsolete Desktop recovery flags are
removed without migrating their value. Explicit
`TALOS_CONFIG` files are operator-owned and skip normalization: remove obsolete
keys when updating those files, including the retired
`agent_node.control_plane.trusted_node_ca_file` Server-dialback setting, keeping
the existing runner and credential files.
Registration and its control-plane TLS/authentication settings are validated together;
an upgrade that cannot preserve a saved Worker identity stops without rewriting
the configuration and requires an explicit repair.

Worker enrollment recovery is internal state at `$TALOS_HOME/.worker-state.json`;
`.worker-state.lock` serializes its updates under the existing configuration lock.
Both files are removed after the identity and protected credential are durable,
or after an existing saved identity successfully registers following interrupted
cleanup. Unknown CreateNode outcomes retain the recovery barrier and use the
existing owned-UUID recovery flow; known identities automatically register on
restart without provisioning another Computer or rotating their credentials.

## Data upgrades and rollback

Protocol 0.4 changes errors, Timeline payloads and history notices. Upgrade the
server, SDKs, Web, Desktop and raw-event consumers together; HTTP integrations
also need coordinated deployment. A successful health check is not protocol parity.
Before migration, stop writers and make a verified, access-controlled consistent
SQLite backup, retaining matching binaries/configuration and required Workspace
sources/Provider artifacts. Rollback restores the old backup and binaries and
loses later writes; binary-only rollback is unsafe. The authoritative migration
details are in [Error contract](../docs/architecture/ERROR_MODEL.md#upgrade-and-rollback).

The 0.1.8 repair is part of the SQLite startup upgrade and covers the legacy
Timeline tables, Provider JSONL artifacts, and `MEMORY.md` documents as one
validated operation. It retains immutable database and file sources before
removing legacy records, and its Product Upgrade task is retried after failure
or skipped after recorded success. Do not edit released SQLx checksums or run
this SQLite repair against another database backend. Validate an existing
history, a continued turn, a new turn, memory reflection, and restart behavior
before treating the upgrade as complete.

## Terminal installation

The release bundle installer lives under [`install/`](install/README.md). It
installs product resources separately from user-owned configuration and runtime
state.

Deployment changes require a real startup or installation path check, not only
static configuration validation.
