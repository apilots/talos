# Talos Server

Use a published version in `.env`; the image repository and version are readable
deployment inputs. Both Compose profiles use the same `.env.example`. Create `.env` from it on first setup.

~~~bash
cp .env.example .env
chmod 600 .env
~~~

## Basic Web/API profile

The default `docker-compose.yml` creates its own persistent volume and exposes
HTTP on port 8080 on loopback. To enable model calls, set a provider key through
the product or configure it in the deployment environment.

~~~bash
docker compose config --quiet
docker compose up -d
curl --fail http://127.0.0.1:8080/health
~~~

## Production profile

`compose.production.yml` uses an existing external home volume and loopback port 8080,
connecting outbound over WSS to `talos-connections` when registered as a cloud Computer.
It requires the reviewed runtime configuration before startup.
`talos.yaml.example` lists shared runtime settings.
The Server image packages the shared `conf/talos-prod.yaml` as its default `conf/talos.yaml`.
Preserve any saved Computer identity when applying settings to an existing home.
Use the [Talos Server production guide](../../TALOS_CLOUD_DEPLOY.md) for preparation,
proxy routing and acceptance.

Set `TALOS_SERVER_DATA_VOLUME` in `.env` to the existing
deployment volume and run:

~~~bash
docker compose -f compose.production.yml config --quiet
docker compose -f compose.production.yml up -d
~~~

For the maintained installation at `/opt/talos-server`, install this production
file as `/opt/talos-server/docker-compose.yml`, not the basic profile.

## Embedded Browser and terminal management

The image includes managed Chromium, the Browser Use driver,
official MCP source snapshot and private container desktop resources. These are
the same runtime inputs as the [runtime image](../../../build/runtime/README.md#managed-browser-boundary).
Both Compose profiles set 1 GiB private shared memory, the existing Chromium
seccomp profile and `no-new-privileges`. Their default profile path refers to
`./chromium-seccomp.json` in this repository. When copying deployment
files elsewhere, copy that profile too and set `TALOS_CHROMIUM_SECCOMP_PROFILE`
to its absolute deployed path. Do not use privileged mode or disable the sandbox.

Refresh this profile with the Server image for restricted Kernel tools.
The Docker profile allows Bubblewrap to set up mounts in its own namespaces
with the default Docker capability set. No `CAP_SYS_ADMIN` is needed.
Inside Docker the launcher masks `/proc` with an empty read-only filesystem
because Docker masks parts of the parent procfs. Commands that depend on
procfs may fail. The restricted child filter denies mount changes and network
connections. An approved standalone `talos worktree` command uses the host's
existing private Gateway attachment.

The profiles do not impose a fixed process memory limit. Set a measured deployment
budget that accommodates Talos Server and the browser workload. Browser/CDP/VNC listeners remain private;
installing their resources does not change authentication defaults. Talos Server
supports Browser tools, desktop viewing and control through the existing
same-origin WebSocket endpoint (`/v1/desktop/stream`), without Cloud enrollment or a public VNC port.
When connected outbound to `talos-connections`, it uses the same bounded Relay
Media Stream over WSS. With `gateway.auth=false`, the deployment's anonymous identity can view and control
only the local desktop. With authentication enabled, viewers need a
verified local account context; logout closes active media. Remote access through
`talos-connections` requires owner authorization and an active Computer lease.

The Server image also includes the `talos` CLI/TUI from the validated TUI product:

~~~bash
docker exec -it talos-server talos
# With a valid user login in the mounted Talos Home and only Server running
docker exec talos-server talos status
~~~

The TUI starts its own embedded runtime using the same persistent Talos home and
settings. It is not a remote terminal frontend attached to the running Server.
Only Server starts automatically. Both images share the
[common diagnostic clients](../../../build/container/README.md); no SSH server,
cron service or privileged debugging process is started.

## Secrets and persistent settings

Uncomment only non-empty provider keys intentionally owned by the deployment.
Omit keys managed through the product UI: an injected empty value would otherwise
override the saved runtime value. Talos writes product settings under its
persistent `$TALOS_HOME`, including a separate `.env`. Do not bind mount the
operator-owned deployment `.env` over that runtime file.
