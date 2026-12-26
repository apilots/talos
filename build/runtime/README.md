# Runtime container environment

`build/runtime/` holds shared runtime templates and container desktop assets
used when building the `talos-server` image (`build/server/Dockerfile`), which
combines the `talos-server`, `talos-connections`, `talos` TUI, and Linux
sandbox launcher binaries alongside the managed container browser and Xvfb/Openbox
desktop.

## Outbound connection configuration

When publishing a containerized `talos-server` to `talos-connections`, prepare an
isolated, writable home with `conf/talos.yaml`, `conf/node.credential` (mode
0600), and provider keys in `.env`.

Create the user-owned Computer through `talos-connections` (`POST /v1/computers`)
and set `connections.base_url` to `https://connections.talos.love`.
Bind `connections.registration` to that issuer, the assigned `node_id` and
`credential_file` as shown in [runner.yaml](runner.yaml). Local TLS tests can
set `connections.trusted_ca_file`. Re-enroll when changing issuer.

All Computer connections use outbound WSS (`/talos/product/connect`) via
`talos-connections`; no inbound listener or port mapping is required on the
Computer container.

```bash
docker run --name talos-server \
  --mount type=bind,source=/path/to/talos-home,target=/home/talos/.talos \
  --env TALOS_HOME=/home/talos/.talos \
  --shm-size=1g --security-opt seccomp=deploy/docker/talos-server/chromium-seccomp.json \
  ghcr.io/apilots/talos-server:latest
```

For a local bind mount owned by another non-root UID, pass `--user UID:GID` and
`--env HOME=/home/talos/.talos`.

## Managed browser boundary

`talos-server` shares the [container runtime installation](../container/README.md)
in both source and packaged product builds. It uses Ubuntu 24.04 and Chromium
supplied by Node Playwright 1.64.1. Browser's manifest and Python dependency
lock come from `build/plugins/official-mcp.json`.

Browser resources start lazily under UID/GID 10001 with a private X display
(Xvfb, Openbox, tint2, xterm, PCManFM). CDP binds to an ephemeral loopback port
and RFB binds to loopback `5900`. Neither port is exposed publicly; Remote
Desktop pixels and input flow exclusively through the authenticated
`talos-connections` WS ticket (`/v1/desktop/stream`) and Relay Media Stream.

Use the supplied Compose security profile and private 1 GiB shared memory. Do
not use privileged mode, host networking/display mounts, `--no-sandbox`, or
`seccomp=unconfined`.
