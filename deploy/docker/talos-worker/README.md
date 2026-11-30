# Talos Worker

This example starts only the published `talos-worker` image. It has no WebUI,
management HTTP listener or Sync client. Dispatch and callbacks use outbound
gRPC Connect to Talos Server with the explicit `transport: direct`
configuration. The Worker needs no inbound port or public domain.

Read [configuration/image version matching](../../README.md#configuration-and-image-versions)
before preparing a Home. This checkout's example requires the owned `management`
schema; the default `v0.1.18` pin must instead use its own release's configuration
and instructions.

## Prepare one owned Computer

1. Sign in to Talos Server and use its authenticated Computer creation API to
   obtain a Computer UUID and issued node credential. The Server determines the
   account owner; a Worker cannot select its owner or use a Cloud password as
   its node credential.
2. Copy `.env.example` to `.env`, set `TALOS_WORKER_NODE_ID` to that UUID and select
   the published image version. Keep `.env` private with mode 0600.
3. Prepare an isolated home and runtime config:

   ~~~bash
   worker_image="$(docker compose config --images)"
   docker run --rm --network none --entrypoint cat "$worker_image" /opt/talos/conf/talos.yaml | grep '^management:' >/dev/null || {
     echo 'Select an image with the management schema, or use its matching release examples.' >&2
     exit 1
   }
   mkdir -p home/conf
   cp talos.yaml.example home/conf/talos.yaml
   ~~~

4. Save the exact issued credential in `home/conf/node.credential`, with no
   quotes or variable assignment. Set the runtime provider key in `home/.env`
   (`TALOS_LLM_DEEPSEEK_API_KEY=...` for this example), or deliberately configure
   a non-empty deployment-owned key in `.env`.
5. Restrict `home/.env` and `home/conf/node.credential` to mode 0600. The published
   image runs as UID/GID 10001; make this isolated home writable and its files
   readable by that UID, for example with `sudo chown -R 10001:10001 ./home`.
   The bind mount intentionally refuses to create a missing home directory.

For a private registration endpoint, set `control_plane_endpoint` and
`trusted_ca_file` in the runtime YAML to that endpoint and its trusted CA. The
public `https://agent.talos.love` endpoint uses system trust.

The example lists the shared configuration fields. Its required `server.gateway` section
does not start HTTP in `talos-worker`; management, channel and Sync sections are
not consumed by this process. Execution tools, model settings and workspace paths
apply to this Worker. `direct` opens a TLS gRPC bidirectional stream to the
Server. `outbound` opens WSS. Both use `control_plane_endpoint` and require
no Server dialback to a Worker listener.

## Validate and start on the chosen Worker host

~~~bash
docker compose config --quiet
docker compose pull talos-worker
docker compose up -d --no-build --pull never talos-worker
docker compose logs --tail 50 talos-worker
~~~

Check the Computer's availability through Talos Server. Do not use a Server HTTP
healthcheck for this outbound Worker. Retain the same home, UUID and credential
when replacing its container; do not run two live Workers with the same identity.
Use a different Compose project, isolated home and issued identity for each
additional Worker.

This directory is a deployment example, not part of the production Server
rollout. Nothing in the Server Compose files starts or deploys this Worker.
See the [Worker image guide](../../../build/worker/README.md) for image/runtime
details.

The [shared container runtime](../../../build/container/README.md) provides local
SSH, network, process and file diagnostic clients. These do not add an inbound
service, credentials, a TUI or extra container privileges.

### Browser runtime

Keep `chromium-seccomp.json` beside `docker-compose.yml`; the standard image's
managed Chromium requires the supplied user-namespace seccomp allowances and
private shared memory. The browser, virtual display and VNC processes start
lazily as the Worker user. No Worker port mapping is added. Browser/CDP/VNC
ports stay private to the container. The product viewer opens an authenticated
WebSocket on the Talos Server origin. The Server relays media through a
dedicated Worker-initiated Agent stream. See the [Cloud deployment guide](../../TALOS_CLOUD_DEPLOY.md#network-boundary)
for the Server and Worker network paths.

See [Worker image browser boundary](../../../build/worker/README.md#managed-browser-boundary)
for pins, profile origin and sandbox requirements. Retain the Worker home when
replacing the container to preserve browser login and explicit pause choices.

The registered Worker does not bind an execution listener. Do not configure
`agent_node.worker_rpc` or provision a Worker server certificate/private key.
Keep the Server's TLS identity and the Worker's optional `worker.registration.trusted_ca_file`
when using a private Server CA. Managed-home upgrades remove the retired block;
remove it explicitly from operator-owned `TALOS_CONFIG` files.

The generic omitted/null transport defaults to `outbound` (WSS). The Docker
image packages `direct` in its runner YAML defaults. Startup Upgrade applies
that default to an existing managed-home runner only when transport is missing
or null, including retained v0.1.18 Talo homes. Explicit transports and identity
settings are preserved. An explicit `TALOS_CONFIG` file remains operator-owned
and must choose `direct` itself; runtime image markers never choose a carrier.
