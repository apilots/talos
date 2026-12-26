# Computer workspace acceptance

Run `just e2e-group 18_computer_workspace` (default mock mode runs `02_routing`–`11_product_ui` with local `mockllm` and `multi_computer_auth` contract auth, runs `13_local_without_cloud` with local `mockllm` and no Cloud, and keeps `01_registration` as a free real Cloud Auth scenario). To run against real Cloud Auth and live model providers, run `just e2e --group 18_computer_workspace --model-mode live`.

| Scenario | Observable acceptance |
| --- | --- |
| `01_registration` | Real device login, protected identity/cache persistence, same UUID after host/connections restart, heartbeat/renewal, disable/recovery, owner isolation and logout |
| `02_routing` | Outbound `talos-server` nodes via `talos-connections`; owner routing, pinned Sessions, Computer file effects, live Timeline/history and restart recovery |
| `03_reliability` | Real long-running tools across lease renewal, progress before settlement, concurrent owner activity and local cleanup |
| `04_collaboration` | Real subagent callbacks through Talos Connections HTTP/Relay routes |
| `05_parity` | Existing attachment/vision, compaction, waiting-input restart and embedded behavior through the outbound carrier |
| `06_workspace` | Target defaults/models/directories, Project/Session affinity, real file/Timeline effects, offline and RPC-timeout metadata, unchanged owner errors, changed defaults and removed saved Workspace |
| `08_configuration` | Real target config persistence/publication, per-node admission, runtime Web Search, failed candidate rollback, retained MemorySearch/MemoryGet and compact after Workspace reload, same UUID restart |
| `10_oauth` | Public relay, real SDK PKCE/issuer/code exchange and MCP tool, node-only credentials, restart, stale/duplicate callbacks, disable/disconnect, original ten-minute expiry and logout |
| `09_plugins` | Real source/install/update/enable/credentials, DeepSeek MCP tool effects, node isolation, concurrent admission, restart and offline rejection |
| `07_environment` | Two real nodes: same document/date/Memory ID isolation, stale-version rejection, index replacement, Skills operations, real Harness document context, owner/offline rejection and restart preservation |
| `11_product_ui` | Two isolated real Chrome clients and one central Server: device login, owned Computer selection, real Computer file effects and live final replies, same-Computer continuation, running-task switch, rename/disable/rejoin, externally-created owned Project continuation with Project/task title in the collapsed header before and after reload, narrow Sidebar/Escape/focus, model settings, drafts, 22-node pagination, unavailable Session and history recovery on reconnect, themes/language and logout/account isolation |

Prerequisites: Rust, Node.js, installed pnpm workspace dependencies, OpenSSL and PyYAML.
`01_registration` (free) and `--model-mode live` runs require `TALOS_CLOUD_SERVER_BIN` pointing to the Cloud fixture executable (or `cloud-server` on `PATH`); default mock mode uses the local `multi_computer_auth` contract auth fixture for `02_routing`–`11_product_ui` and no Cloud for `13_local_without_cloud`. Registration, OAuth and product UI additionally need Caddy 2.9+ on PATH (or `TALOS_E2E_CADDY_BIN`); execution needs lsof, and `--model-mode live` requires a funded provider configured in `.env`. Product UI requires installed Google Chrome (or `TALOS_E2E_CHROME_BIN`). `TALOS_E2E_PREFERRED_MODELS` selects an existing model in live mode.

`01_registration` starts real Auth, `talos-connections`, TLS ingress and two actual
Desktop controllers/SDK/app-server hosts. Device approval uses the real Auth API;
HTTP Computer APIs and connection/relay routes share the same origin. No fabricated AuthService,
cached token injection or database mutation is used. Desktop retains a management DB and an embedded runtime.
Independent Connections servers share business metadata through Sync, covered by group 19.
Outbound execution becomes available only after Connect
publication and a healthy heartbeat.

Execution reuses the existing multi-computer scenario helpers with outbound node
configuration: remote execution uses outbound WSS Relay without public inbound access.
File observations remain on `talos-server` node homes; persistent product
state and Timeline observations remain on their owning node stores.

Evidence lives under `reports/18_computer_workspace/<scenario>/`. Raw credentials
travel only through in-memory API responses and protected temporary home files,
never the report. SQLite assertions are read-only. Shared setup owns cleanup;
`TALOS_MULTI_COMPUTER_KEEP_TMP=1` retains homes containing test credentials.

To run registration alone: `just e2e-case 18_computer_workspace/01_registration`.
Registration and all execution/environment slices have passed with real services
and DeepSeek. Current product UI acceptance launches real Chrome against the central Server.
Desktop registration is covered by `01_registration`; native local Desktop
interaction is covered by group 13. `13_local_without_cloud` verifies local
execution and restart with an unregistered embedded runtime.

Earlier packaged Desktop results remain historical evidence in the verification record.

Local smoke uses an isolated copy of DEV YAML with explicit local mode and no
login. Cloud acceptance retains real authentication. Model credentials copied
for local smoke are removed before retaining screenshot evidence.

The topology uses isolated processes/homes on one Mac. Public connections.talos.love,
physical multi-host/network validation and release signing remain unverified;
the local SNAPSHOT package is ad-hoc signed. See the tracked
[verification record](../../../spec/feat-043-computer-workspace/verification.md).

`07_environment` passed its six assertions with real nodes and DeepSeek.
Connect receipt windows also passed ordinary-burst and stalled-consumer regressions;
the existing reliability and direct-routing cases passed again after that change.

The product UI driver clicks the real login button and lets AuthPage poll and save
identity. Approval uses the public device-login API (`multi_computer_auth` stateful contract auth in default mock mode, or real Cloud Auth in `--model-mode live`). An isolated main-process CDP
observer replaces only Electron's OS browser opener to avoid opening a user's
browser; native auth RPCs and persistence are unchanged. Chrome uses its isolated
profile and actual device-approval tab. Pending enrollment and saved-credential recovery remain covered by the existing registration and host tests.

`12_output_logs` is local Docker topology acceptance for Bash spill files. It uses
the existing secretless Auth/model protocol fixture, a real native Server and a
real outbound container node. No paid model or Cloud account is needed. The case verifies
container-only user Workspace ownership, bounded model replies, Grep/Read, replacement
of the container with its named volume retained, SIGKILL capture recovery, and
startup/periodic cleanup after persisted deletion-intent/expiry fault injection. It preserves
an unrelated file and checks that a retained reference remains readable. These
observations do not claim physical power-loss or multi-machine coverage. The fixture overrides only the cleanup interval to one second; product defaults remain one hour. It checks idle cleanup without Bash, failure diagnostics and graceful task start/stop logs. The
smaller native `06_tools/output_logs` remains the hosted PR regression.

Build the standard Server image from the current checkout before running this
case; the image is supplied and is never overwritten or removed by the runner:

```bash
python3 talos-e2e/scripts/image_context.py . .tmp/output-logs-image/talos
docker build -f build/server/Dockerfile -t talos-server:output-logs-local .tmp/output-logs-image
TALOS_E2E_SERVER_IMAGE=talos-server:output-logs-local just e2e-case 18_computer_workspace/12_output_logs
```

The output-log case also seeds more than 4096 owned logs across active and offline user Workspaces while the container is stopped. A 3600-second interval requires one startup round to reclaim every expired fixture, preserve unexpired/unknown data, isolate malformed ownership, and recover quota after a later container replacement. Existing references are read again through the real Server/container route. Generic guard-task start/run/stop logs are required. The ordinary native output-log case covers retention, TTL removal and the missing-reference result in the gated Bash/Grep/Read flow.
