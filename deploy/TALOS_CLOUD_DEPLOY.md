# Talos Cloud deployment

Talos separates the directory-only cloud connection plane from
single-node Computer execution:

- **`talos-connections`** (`bin/talos-connections`) is the cloud connection plane
  and Relay server (`ConnectionsServer`, `ConnectionsDirectory`, `ConnectionsStore`)
  with **zero business tables** (`data/talos-connections.db`). It owns Computer directory
  registration, lease authority, HTTP/SSE forwarding, Preview subdomain routing,
  in-memory OAuth state-hash callback routing, and Remote Desktop WebSocket
  ticket routing over Relay Media Stream.
- **`talos-server`** (`bin/talos-server`) is a full single-node Computer
  (API, Web UI, `talos-store`, `talos-service`, `talos-files`, embedded Browser
  runtime). It runs locally or in Docker and connects **outbound over WSS** to
  `talos-connections` when published as a cloud Computer.
- **`app-server`** (`bin/app-server`) is the Desktop local JSON-RPC Computer
  runtime, which similarly connects **outbound over WSS** to `talos-connections`
  after device login.

Managed Talo (`feat-054`), `compose.managed-worker.yml`, standalone
`talos-worker`, and inbound 9443 gRPC (`/talos.agent.v1.*`) are retired.

### Network boundary

- Web and Desktop clients connect to `talos-connections` (or directly to a local
  `talos-server` in standalone mode) over HTTPS/SSE for product APIs and
  WebSocket (`RelayLane::Media`) for Remote Desktop media.
- Registered `talos-server` and Desktop `app-server` Computers initiate outbound
  TLS/WSS connections to `talos-connections` (`connections.base_url` in YAML). The Desktop
  JSON-RPC `DesktopComputerIdentityResponse` schema reports
  `connectionsEndpoint` / `connectionsTrustedCaPem`. Computers require no public
  inbound listener or port mapping.
- Reverse proxies routing to `talos-connections` or `talos-server` HTTP port
  `8080` must preserve `Host` and `Origin` headers for WebSocket upgrades,
  disable SSE buffering and compression on `/v1/sessions/*/events`, route
  `/v1/connections/*` to `talos-connections`, and route Computer outbound WSS
  upgrades (`/talos/product/connect`) with HTTP/1.1 WebSocket Upgrade.
- Browser, CDP, and VNC listeners remain bound to loopback inside the Computer's
  container or host. Remote desktop pixels and input flow exclusively over the
  authenticated `talos-connections` WS ticket and Relay Media Stream.

## Hosted Connections cutover

Use the [dedicated deployment unit](docker/talos-connections/README.md).
Keep Cloud login at `api.talos.love` and account UI at `cloud.talos.love`.
The public Web UI, directory, Relay and callbacks share `https://connections.talos.love`.
Serve isolated previews under `*.preview.talos.love`. Configure DNS and a
public certificate for both names. Merge the [Nginx](nginx/talos.conf.example)
or [Caddy](caddy/Caddyfile.example) virtual host with the existing proxy.
Preserve Host including ports, overwrite forwarded protocol, and relay WebSockets
and unbuffered event streams to `127.0.0.1:18080`. Restrict access to this
upstream to the proxy host. Update Cloud return URLs, OAuth registrations,
preview links and Desktop links.

Validate the published packages and image digest locally. After a human
approves deployment, stage that same digest privately. Freeze legacy writers and snapshot the old image, volume, configuration,
proxy and DNS together. Start with a fresh Connections volume. Keep Cloud identity
and all prior Server business data separate. Activate the new host, retire the
old route without redirects or token forwarding, and run the acceptance gates
below. Record the operator, SHA, digests, platform, configuration and volume
hashes, backup locations and sanitized results in the deployment record.
Before new writes, rollback requires stopping Connections and restoring the
matching old snapshot, proxy and DNS together. After writes, isolate both
generations and reconcile changes before restoring service.

## Docker production on talos-host

The following Server instructions apply only to a standalone Computer.

This runbook applies to the existing Talos service at `/opt/talos-server`.
Apply production changes only in an authorized deployment window. Cloud and
shared proxy settings have their own rollout procedures.

### Deployment products

- `talos-connections` is the standalone connection plane and Relay service for
  Computer registration, leases, HTTP/SSE forwarding, Preview, OAuth callback
  routing, and Remote Desktop media routing.
- `talos-server` is the single-node Web/API and Computer execution service,
  packaged with `talos-connections`, `talos`, and the Linux sandbox launcher.
- Desktop (`app-server`) and TUI (`talos`) are user-side clients; Desktop
  publishes its local Computer outbound over WSS to `talos-connections` when
  signed in.

### Ownership and release

| Endpoint | Owner |
| --- | --- |
| `api.talos.love` | Existing Cloud login, account/role, and token introspection |
| `connections.talos.love` | `talos-connections`: Computer directory, leases, outbound WSS Relay (`/talos/product/connect`), `/v1/connections/*`, Preview, OAuth routing, and Remote Desktop WS tickets |

Each Computer (`talos-server` or `app-server`) owns its own `talos-store`
SQLite database, history JSONL logs, and file storage. Pure `talos-connections`
stores only connection-plane `agent_nodes` and host identity tables with zero
business data. Desktop login automatically enrolls its `app-server` Computer
with an owned UUID and credential; `talos-server` uses outbound WSS enrollment
or standalone local mode. Registration never accepts a self-selected owner.

Set `TALOS_SERVER_IMAGE` and `TALOS_SERVER_VERSION` in the deployment `.env` to
a published release tag. Published versions provide `linux/amd64` and
`linux/arm64` images.

### Deployment files

- [Production config](docker/talos-server/talos.yaml.example): deployment profile
  with authentication and Cloud/Connections URLs.
- [Production Compose](docker/talos-server/compose.production.yml): loopback
  `8080`, external existing home volume, read-only TLS directory, and
  1 GiB of shared memory for the embedded Browser.
- [Basic Compose](docker/talos-server/docker-compose.yml): single-host Web/API
  profile with its own persistent volume and loopback port `8080`.
- [Deployment environment](docker/talos-server/.env.example): copy to `.env`
  beside the Compose file. Comments separate the image version, existing volume
  name, and absolute TLS directory from provider secrets. Keep this file separate from the Connections deployment.
- [Caddy](caddy/Caddyfile.example) or [Nginx](nginx/talos.conf.example): proxy
  examples. Merge only the relevant virtual host into the existing proxy; do not
  replace the whole proxy configuration or the existing Cloud API site.

### Persistence and configuration

Set `TALOS_SERVER_DATA_VOLUME` to this installation's home volume (the example
uses `talos-server_talos-data`), mounted at `/home/talos/.talos`. Compose
declares it **external** so a wrong or missing name fails instead of silently
creating an empty replacement. Confirm its exact name and contents before any
authorized rollout. Do not run `down -v` or prune.

Keep the whole home: `conf/`, `.env`, `data/` (SQLite, history JSONL, and
files), workspace data, and account caches. Preserve any existing node UUID,
credential, and enrollment state when adapting retained configuration. Never
reuse credentials with a different issuer.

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

Use the sample only as a new or reviewed configuration. Existing databases
require the coordinated backup/upgrade procedure in
[deployment guidance](README.md#data-upgrades). The runtime derives SQLite paths
from `TALOS_HOME`; do not add `storage.connection_string` or `logging.file`
overrides.

### Configuration-only redeployment

For deployment-file changes using the same published Server version, preserve
its named volume, runtime YAML, product-writable `.env`, and TLS identity. No
package build, new release, or business-data backup/restore is needed for this
configuration-only procedure.

Install `deploy/docker/talos-server/compose.production.yml` as
`/opt/talos-server/docker-compose.yml`; the repository basic Compose example
is a different profile. Keep the production `.env` beside the installed file.
Install `deploy/docker/talos-server/chromium-seccomp.json` at
`/opt/talos-server/chromium-seccomp.json` and set
`TALOS_CHROMIUM_SECCOMP_PROFILE=/opt/talos-server/chromium-seccomp.json`
in that deployment `.env`. The shared profile and 1 GiB shared memory support
the Server image's embedded Browser without disabling Chromium's sandbox.

With Server still running, validate the Compose file and pull the Server image:

```bash
cd /opt/talos-server
docker compose config --quiet
docker compose pull talos-server
```

If the writable YAML needs editing, run `docker compose stop talos-server` and
apply the reviewed changes to the existing file. Then start the service:

```bash
docker compose up -d --no-deps --no-build --pull never talos-server
docker compose ps
```

Check the configured image/version, unchanged volume/TLS mounts, preserved
provider settings, and healthy authenticated startup.

### Version or data upgrades

1. Record the current container/image digest, Compose/env hashes, volume, and
   health using only `/opt/talos-server` and its own container. Do not print
   secret values.
2. Prepare the new Compose, `.env`, reviewed `conf/talos.yaml`, TLS identity, and
   proxy fragment offline. Validate with the installed proxy version.
3. In a local disposable directory, copy `docker/talos-server/.env.example` to
   `.env` and `docker/talos-server/compose.production.yml` beside it. Copy the
   shared `docker/talos-server/chromium-seccomp.json` too and set
   `TALOS_CHROMIUM_SECCOMP_PROFILE` to that test copy's absolute path, then run:

   ```bash
   docker compose --project-name talos-server \
     -f compose.production.yml config --quiet
   ```

   This only validates configuration. Use placeholder secrets for local checks;
   production `.env` must remain private with mode 0600. Keep resolved
   production config private because Compose can expand provider secrets.
4. **Stop here without deployment authorization.** Later, stop writers for this
   Talos service, take a consistent access-controlled backup of its entire home,
   and verify the backup against the original image in isolation.
   A live filesystem copy of SQLite/WAL is not a verified consistent backup.
5. During that later window, install only the reviewed files for this service,
   preserve the external volume, and start the selected version with the same
   Compose project/service identity. Do not create a second writer on the
   existing volume. Confirm migrations/startup and then update the proxy
   fragment if needed.
6. Run the acceptance checklist below before declaring launch complete. Do not
   clear a stale history cursor, edit SQL, move a release tag, or fall back to
   another Computer to make a check pass.

After a SQLite migration, reverting only the binary or image is unsafe.
Stop writers and restore the matching old home backup, configuration, and image
digest together while the target instance is stopped. Restoration loses writes
made after the backup point.

### Acceptance and launch gates

Use an explicitly authorized acceptance account and private isolated local homes.
Do not record passwords, access/refresh tokens, node credentials, device codes,
or workspace contents in committed evidence. Use named disposable test resources;
clean up only those resources. Do not inject tokens/SQL or patch the application
to bypass a failed login, registration, or history assertion.

| Gate | Required observation |
| --- | --- |
| Version/startup | Recorded digest and architecture, successful migrations, Connections health reports service `talos-connections` and `auth_enabled: true` |
| Public transport | Valid certificate, real outbound WSS registration and Relay streams through `talos-connections`; HTTP health alone is insufficient |
| Desktop enrollment | Actual device login approval/polling, owned UUID/credential saved by the host; restart reuses identity without manual Computer creation |
| Outbound Server | Owner-created UUID/credential; outbound WSS registration without a published port; lease reaches available |
| Lease/revocation | Several lease/renewal cycles, reconnect, disable, and credential rotation; old credentials/streams rejected |
| Account boundary | Another authorized account cannot view/execute/rotate the first account's private Computer |
| Real execution | Client B dispatches to Computer A over `talos-connections`; actual tool file stays on A; live progress, final result, and callbacks return to B |
| Independent faults | When `talos-connections` is offline, remote routing becomes unavailable and local execution remains usable |
| Restart/recovery | Restart preserves UUID/directory and reconnects; offline target remains explicit, no implicit reassignment or active-Turn takeover |
| Operations | Backup restore observed; disk/DB errors, authentication failures, connection/reconnect failures, and certificate expiry have owned alerts |

Record image/source, topology, timestamps, actual assertions, and limitations in
ignored root `output/`; summarize results and blockers in the deployment PR. Label
local isolated processes, Docker NAT, and real public/physical-machine checks
separately. Record any unavailable checks and their outstanding acceptance
criteria.
