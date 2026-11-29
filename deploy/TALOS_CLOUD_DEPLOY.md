# Talos Cloud deployment

Choose a Runtime for the managed Talo lifecycle on each Talos Server. The
Server runs one active Runtime when Talo is enabled. The manual Worker examples
use outbound Connect and leave deployment under operator control. Clients
reach Workers through the Server relay.

| Runtime | Deployment | Talo Home |
| --- | --- | --- |
| Docker Engine | One Linux host and one Docker Engine. Docker Compose runs Server. The managed overlay mounts the host Docker Unix socket into Server. | Named Docker volume. |
| Kubernetes | One Server Deployment and ClusterIP Service. The Runtime uses the Kubernetes API through a namespace-scoped identity. | Independent PVC, `100G` by default. Hard quota depends on the verified StorageClass. |

Use the [local k3d quick start](kubernetes/README.md#quick-start-with-local-k3d)
to create a disposable cluster. The [Kubernetes deployment guide](kubernetes/README.md)
covers Server, namespace RBAC, StorageClass, and manual Worker setup. Start with the
in-cluster ServiceAccount, or configure a mounted kubeconfig Secret or a
write-only pasted kubeconfig in **Settings → Runtime**. Saved Runtime changes
take effect after a controlled Server restart. Changing the target requires
that the Server own no managed Talo resources.

### Runtime profiles and defaults

`server.managed_workers.kind` is set by the Server deployment and selects
one of the two profiles. Settings displays the configured kind as read-only.
Each backend can define `worker` with its own digest-pinned `image`,
`control_plane_endpoint` (the HTTPS Agent origin reachable from the Worker)
and `trusted_ca_file` (a PEM certificate bundle available to Server, or
`null` for system trust). A backend without a `worker` block inherits the
shared connection fields directly under `server.managed_workers`. The Server
validates the deployed profile. In Settings, saving that profile preserves
the other profile. The idle sleep timeout is shared.

Server YAML owns deployment settings, including the Docker Unix socket,
mounted kubeconfig path, Kubernetes seccomp profile and the defaults below.
Settings shows deployment-only fields as read-only.

| YAML setting | Default | Effect |
| --- | --- | --- |
| `resources.cpu_cores` | 4 | Worker CPU limit. |
| `resources.memory_bytes` | 8 GiB | Worker memory limit. |
| `resources.shm_bytes` | 1 GiB | Worker shared memory size. |
| `kubernetes.home_bytes` | 100 GB | Capacity requested for each new Home PVC. Existing PVCs retain their size. |
| `server.runtime.idle_timeout_seconds` | 900 s | Time before an idle Talo sleeps. Administrators can also edit this field in Settings. |
| `server.runtime.request_wait_seconds` | 45 s | How long an interactive request waits for a Worker. |
| `server.runtime.start_timeout_seconds` | 120 s | Worker startup and registration deadline. |
| `server.runtime.wake_cooldown_seconds` | 60 s | Retry interval after a failed Wake. |

Resource settings apply when creating a compute revision. Docker Home uses a
named volume without a disk quota. With the bundled local Kubernetes
StorageClass, the first consumer places the Home volume and the bound PV's
node affinity constrains every replacement Worker Pod. Stop, Start and Reset
keep the PVC. If the volume's node is unavailable, the Pod waits for that
node. See [Kubernetes local volumes](https://kubernetes.io/docs/concepts/storage/volumes/#local)
and [volume binding mode](https://kubernetes.io/docs/concepts/storage/storage-classes/#volume-binding-mode).

### Network boundary

- Desktop and Web use the Server origin for HTTP, SSE and desktop WebSocket
  traffic. Outbound Workers initiate their TLS connection to the Server Agent
  endpoint.
- Docker-managed Talos share a bridge with inter-container connectivity disabled
  on Linux Engines that enforce bridge firewall rules. Talo containers and the
  standalone Worker Compose example publish no host ports. In the
  Docker production profile, only Server publishes host loopback ports
  `8080` and `9443` for the host proxy.
- Kubernetes Workers run in separate Pod network namespaces and use the
  Server ClusterIP Service. The Worker manifests and Runtime add no Worker
  Service or host port. Managed Pod ingress is denied by NetworkPolicy on a
  cluster that enforces it.
- Browser, CDP and VNC listeners stay on the Worker loopback. The Server relays
  desktop media through a dedicated Worker-initiated Agent stream. The Worker
  keeps its own Provider configuration.

### Local access and public ingress

For local k3d, Workers use `https://talos-server.talos.svc:9443` with the
configured TLS trust. That DNS name is scoped to the cluster. On the
workstation, forward only the Server HTTP Service and open
`http://127.0.0.1:8080` in Web or set it as `TALOS_DESKTOP_SERVER_URL`:

```bash
kubectl --context "$KUBE_CONTEXT" -n talos port-forward --address 127.0.0.1 service/talos-server 8080:8080
```

For production access from outside the host or cluster, reuse an existing
reverse proxy or ingress for one HTTPS Server domain. The
[Caddy](caddy/Caddyfile.example) and [NGINX](nginx/talos.conf.example) host
examples use Docker loopback upstreams.
For Kubernetes, point the existing ingress at the Server Service and preserve
the same protocol routing:

| Request path | Server upstream |
| --- | --- |
| `/talos.agent.v1.*` | TLS Agent port `9443` with HTTP/2 and verified upstream TLS. Keep the original path. |
| `/talos/worker/*` | The same TLS Agent port `9443` with HTTP/1.1 WebSocket Upgrade and verified upstream TLS. Leave the HTTP/2 gRPC route intact. |
| `/v1/sessions/*/events` | HTTP port `8080` with SSE buffering and compression disabled. |
| `/v1/desktop/stream` | HTTP port `8080` with WebSocket upgrade and the original Host and Origin. |
| Other Web and API routes | HTTP port `8080`. |

Cluster Workers continue to use Service DNS. External outbound Workers
connecting through the ingress use its HTTPS Agent origin. Use a local domain when testing DNS or TLS ingress behavior.
The loopback workflow is sufficient for routine local verification.

See [Kubernetes Service DNS](https://kubernetes.io/docs/concepts/services-networking/dns-pod-service/),
[Kubernetes port forwarding](https://kubernetes.io/docs/tasks/access-application-cluster/port-forward-access-application-cluster/)
and [NGINX WebSocket proxying](https://nginx.org/en/docs/http/websocket.html).

## Docker production on talos-host

This runbook applies to the existing Talos service at `/opt/talos-server`.
Apply production changes only in an authorized deployment window. Cloud, Sync
and shared proxy settings have their own rollout procedures.

### Deployment products

- `talos-server` is the Compose service for Web/API, Computer registration,
  leases and authenticated execution/resource relay.
- `talos-worker` is the independent execution process and Docker image. It uses
  its owned Computer credential to register with Talos Server; see the
  [Worker deployment guide](../build/worker/README.md).
- Desktop and TUI are user-side clients. Desktop may start an embedded Worker;
  that does not introduce another cloud service or deployment product.

### Ownership and release

| Endpoint | Owner |
| --- | --- |
| `api.talos.love` | Existing Cloud login, account/role and token introspection |
| `agent.talos.love` | One Talos Server instance: Computer directory, leases, Worker/Manager Connect and authenticated RPC/resource relay |
| `sync.talos.love/v1/sync` | Existing independent WSS account-data synchronization |

Desktop and Server keep their own management databases. The current coordinator
owns its Turn/Timeline; Talos Server forwards calls and callbacks. Pure Workers have
no management Session DB or Sync client. Desktop login automatically enrolls its
embedded Worker; standalone Workers receive an owned UUID and credential through
the authenticated Computer API. Registration never accepts a self-selected owner.

Set `TALOS_SERVER_IMAGE` and `TALOS_SERVER_VERSION` in the deployment
`.env` to a published image containing the selected Runtime. When enabling
managed Talo with the Docker profile, pin the compatible Worker image by digest
in `server.managed_workers.docker_engine.worker.image`. Published versions provide
amd64/arm64 images.
Route HTTP and gRPC to the same Server instance because its live Registry and
Connect handles belong to that process.

### Deployment files

Before applying these examples, follow [configuration/image version matching](README.md#configuration-and-image-versions).
Their owned `management` schema requires a matching image; the retained v0.1.18
pins use their own release's template and documentation. Never overwrite that
release's Home with an unreleased checkout's schema.

- [Production config](docker/talos-server/talos.yaml.example): complete owned-tree deployment profile
  for a matching image release, authentication, TLS control-plane listener on 9443,
  in-process embedded Worker, and the existing Cloud/Sync URLs.
- [Production Compose](docker/talos-server/compose.production.yml): loopback 8080/9443, external
  existing home volume, a read-only TLS directory and 1 GiB of shared memory.
- [Managed Docker Engine overlay](docker/talos-server/compose.managed-worker.yml):
  adds the Docker socket and its group to Server when enabling managed Talo.
  Follow the [Docker Runtime setup](docker/talos-server/README.md#talo-on-a-single-docker-host)
  for the Server configuration and Worker-reachable TLS endpoint.
- [Deployment environment](docker/talos-server/.env.example): copy to `.env` beside
  the Compose file. Comments separate the image version, existing volume name and
  absolute TLS directory from provider secrets. This is the only deployment env file.
- [Caddy](caddy/Caddyfile.example) or [Nginx](nginx/talos.conf.example): agent-only
  virtual host. Merge only that virtual host into the existing proxy; do not
  replace the whole proxy configuration or the API/Sync sites.

The profile lists current shared runtime settings and leaves MCP servers and
personal plugin roots empty. It retains the ordinary Server runtime and private
embedded Worker. Review the default DeepSeek
model/provider and any existing instance-specific resources before rollout;
private remote Workers retain their own model/search configuration and keys.
Do not copy a macOS PATH or browser executable into the Linux service.

### Persistence and configuration

Set `TALOS_SERVER_DATA_VOLUME` to this installation’s home volume (the example
uses `talos-server_talos-data`), mounted at
`/home/talos/.talos`. Compose declares it **external** so a wrong/missing name
fails instead of silently creating an empty replacement. Confirm its exact name
and contents before any authorized application. Do not run `down -v` or prune.

Keep the whole home: `conf/`, `.env`, `data/` (SQLite and files), workspace data,
account/session caches and synchronization state. Preserve any existing node
UUID, credential and enrollment state when adapting retained configuration.
Never overlay an existing identity with the template's `runner: null`.

Install the reviewed configuration as `conf/talos.yaml` **inside that home**.
Keep its directory and file writable by UID/GID 10001: account enrollment updates
YAML with atomic replacement. A read-only or single-file bind mount of the live
config prevents that lifecycle. TLS files are a separate read-only bind mount;
`create_host_path: false` prevents an accidental empty certificate directory.

The operator-owned `/opt/talos-server/.env` supplies Compose interpolation and
container environment values. Talos writes secrets to `$TALOS_HOME/.env` inside
the persistent home, a separate file; it does not rewrite the deployment file or
its comments. Do not bind mount the deployment file over the runtime file.
Injected process environment takes precedence over runtime-file values, even
for an empty string. Omit deployment entries for product-managed keys; uncomment
only non-empty values when the operator deliberately owns that key. Saving a
key through the product UI writes the runtime file, not this deployment file.
Both Compose profiles use `TALOS_SERVER_IMAGE` and `TALOS_SERVER_VERSION` from
this deployment file. Change the version field to select another published release.

Use the sample only as a new/reviewed configuration. Existing databases require
the coordinated backup/upgrade procedure in [deployment guidance](README.md#data-upgrades-and-rollback).
The runtime derives SQLite paths from `TALOS_HOME`; do not add
`management.storage.connection_string` or `common.logging.file` overrides.

### TLS and proxy routing

The public origin is `https://agent.talos.love:443`. Route
`/talos.agent.v1.*` to `https://127.0.0.1:9443` without stripping paths; this covers
NodeControl, NodeManagement, Coordinator, peer files and resource callbacks.
Route `/talos/worker/*` to the same verified TLS listener over HTTP/1.1 Upgrade
for personal Worker WSS registration and Connect, without changing the HTTP/2
gRPC route. Web and API requests go to 8080. Preserve the original Host and Origin on
the desktop WebSocket, flush SSE without buffering or compression, and preserve
authentication metadata and bidirectional HTTP/2 streams. The host proxy samples assume a proxy on the host, not in a
separate container where loopback points elsewhere.

The current control listener requires its own TLS identity. Prepare a private
upstream certificate with SAN `talos-agent.internal`, signed by the CA trusted by
the proxy. Store `server.crt`, `server.key` and `ca.crt` under
`/opt/talos-server/tls`; restrict the key to the service UID/group and allow the
proxy to read the CA. Keep the private CA signing key offline. Caddy verifies the
upstream name/CA; Nginx explicitly enables verification. Never disable validation.
Nginx also needs the existing public certificate at its documented example paths;
Caddy may retain its existing public certificate automation. Match the installed
proxy version and certificate management before applying a site fragment.

The Caddy example uses the current `tls_trust_pool file` directive. On an
existing Caddy 2.6 installation, use its supported equivalent inside the same
HTTP transport block:

```caddyfile
tls_trusted_ca_certs /opt/talos-server/tls/ca.crt
```

Keep `versions 2` and `tls_server_name talos-agent.internal` on the gRPC handle.
The `/talos/worker/*` handle uses the same name and CA with `versions 1.1`.
Validate with the installed binary before reloading; upgrading a shared proxy
is a separate operation.

If `/opt/talos-server` is root-only, give Caddy a readable copy of the **public**
CA certificate at `/etc/caddy/talos-agent-ca.crt` and use that path in its trust
directive. Keep the service directory permissions and private keys restricted;
test CA readability as the proxy's service user, not only as root.

Worker/Desktop clients trust the public edge certificate using system roots;
leave client `trusted_ca_file` null for the public endpoint. Both WSS and gRPC
Connect use the Server certificate. Workers need no public execution listener.
The RPC listener reads its certificate at startup; certificate replacement needs
a controlled Talos restart, followed by reconnect acceptance.

For a Cloudflare-proxied Agent origin, enable gRPC for the zone and verify
HTTP/2 over TLS on port 443 before accepting public Worker registrations.
See [Cloudflare gRPC requirements](https://developers.cloudflare.com/network/grpc-connections/),
[Caddy upstream TLS](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy)
and [Nginx gRPC](https://nginx.org/en/docs/http/ngx_http_grpc_module.html).

### Configuration-only redeployment

For deployment-file changes using the same published Server version, preserve
its named volume, runtime YAML, product-writable `.env` and TLS identity. No
package build, new release or business-data backup/restore is needed for this
configuration-only procedure.

Install `deploy/docker/talos-server/compose.production.yml` as
`/opt/talos-server/docker-compose.yml`; the repository basic Compose example
is a different profile. Keep the production `.env` beside the installed file.
Install `deploy/docker/talos-worker/chromium-seccomp.json` at
`/opt/talos-server/chromium-seccomp.json` and set
`TALOS_CHROMIUM_SECCOMP_PROFILE=/opt/talos-server/chromium-seccomp.json`
in that deployment `.env`. The shared profile and 1 GiB shared memory support
the Server image's embedded Browser without disabling Chromium's sandbox.
For managed Talo, install `compose.managed-worker.yml` beside the production
Compose file and set the host Docker socket GID in the deployment `.env`.

Review the site's writable `conf/talos.yaml` before rollout. When first enabling
managed Talo, copy the example's `server.managed_workers` block only if the site
value is absent or `null`, then set the site's image digest, Agent origin, CA
and resource limits. Review the site's `server.runtime` timeouts.
For an existing runtime, preserve its settings and apply
only the intended changes. While managed instances own resources, keep the
runtime target unchanged, as required by **Settings → Runtime**.

With Server still running, validate the selected Compose files and pull the
Server image. For a TLS-only deployment, omit the managed Worker overlay.

```bash
cd /opt/talos-server
compose=(docker compose -f docker-compose.yml -f compose.managed-worker.yml)
"${compose[@]}" config --quiet
"${compose[@]}" pull talos-server
```

For managed Docker deployments, set `worker_image` in the shell to the full
Worker image reference (including its digest) from the site's intended runtime
configuration. Run `docker pull "$worker_image"`
against the same Docker Engine the Server uses. Complete these pulls before
stopping Server so the first Worker can start from the local image.

If the writable YAML needs editing, run `"${compose[@]}" stop talos-server`
and apply the reviewed changes to the existing file. Then start the service:

```bash
"${compose[@]}" up -d --no-deps --no-build --pull never talos-server
"${compose[@]}" ps
```

Check the configured image/version, unchanged volume/TLS mounts, preserved
provider settings and healthy authenticated startup. Verify only affected
HTTPS/gRPC paths. Run the full acceptance checklist for a first production
rollout or relevant product changes, rather than repeating unrelated business
flows for deployment-file naming changes.

### Version or data upgrades

1. Record the current container/image digest, Compose/env hashes, volume and health
   using only `/opt/talos-server` and its own container. Do not print secret values.
2. Prepare the new Compose, `.env`, reviewed `conf/talos.yaml`, TLS identity and
   agent proxy fragment offline. Validate with the installed proxy version.
3. In a local disposable directory, copy `docker/talos-server/.env.example` to `.env` and
   `docker/talos-server/compose.production.yml` beside it. Copy the shared
   `docker/talos-worker/chromium-seccomp.json` too and set
   `TALOS_CHROMIUM_SECCOMP_PROFILE` to that test copy's absolute path, then run:

   ```bash
   docker compose --project-name talos-server \
     -f compose.production.yml config --quiet
   ```

   This only validates configuration. Use placeholder secrets for local checks;
   production `.env` must remain private with mode 0600. If the deployment
   enables Docker-managed Talo, render again with the managed overlay and a
   test socket GID. Keep resolved production config private because Compose can
   expand provider secrets.
4. **Stop here without deployment authorization.** Later, stop writers for this
   Talos service, take a consistent access-controlled backup of its entire home,
   and verify that the backup restores in isolation with the original image.
   A live filesystem copy of SQLite/WAL is not a verified consistent backup.
5. During that later window, install only the reviewed files for this service,
   preserve the external volume, and start the selected version with the same Compose
   project/service identity. Do not create a second writer on the existing volume.
   Confirm migrations/startup and then update only the agent proxy fragment.
6. Run the acceptance checklist below before declaring launch complete. Do not
   clear a stale history cursor, edit SQL, move a release tag or fall back to
   another Computer to make a check pass.

For rollback, stop writers and restore the **matching old home backup, config and
old image digest together**. Binary-only rollback after migration is unsafe;
restoring a backup loses later writes. Record that cutoff. Retain the failed
upgrade's data separately for investigation. Never restore over a live writer.

### Acceptance and launch gates

Use an explicitly authorized acceptance account and private isolated local homes.
Do not record passwords, access/refresh tokens, node credentials, device codes or
workspace contents in committed evidence. Use named disposable test resources;
clean up only those resources. Do not inject tokens/SQL or patch the application
to bypass a failed login, registration or history assertion.

| Gate | Required observation |
| --- | --- |
| Version/startup | Configured published Server version, successful migrations; health reports auth enabled |
| Public transport | Valid certificate, HTTP2 ALPN, real SDK Register and both Connect streams through the public origin; HTTP health alone is insufficient |
| Desktop enrollment | Actual device login approval/polling, owned UUID/credential saved by the host; restart reuses identity without manual Computer creation |
| Pure Worker | Owner-created UUID/credential; outbound registration without a published port; lease/Connect reaches available |
| Lease/revocation | Several lease/renewal cycles, reconnect, disable and credential rotation; old credentials/streams rejected |
| Account boundary | Another authorized account cannot view/execute/rotate the first account's private Computer; unowned Server embedded execution rejected |
| Real execution | B dispatches to A on another physical machine/network; actual tool file stays on A; live progress, final result and callbacks return to B |
| Sync integration | Existing H shares complete facts; another management host continues the same Computer/Session after durable history is available |
| Independent faults | Sync disabled does not break current execution or registration; G offline makes remote routing unavailable while local execution remains usable |
| Restart/recovery | Server restart preserves UUID/directory and reconnects; offline target remains explicit, no implicit reassignment or active-Turn takeover |
| Operations | Backup restore observed; disk/DB errors, authentication failures, connection/reconnect failures and certificate expiry have owned alerts |

Record image/source, topology, timestamps, actual assertions and limitations in
ignored root `output/`; summarize results and blockers in the deployment PR. Label local isolated
processes, Docker NAT and real public/physical-machine checks separately.
Record any unavailable checks and their outstanding acceptance criteria.
