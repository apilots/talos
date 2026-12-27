# Gateway client configuration

[Design](design.md) · [Authentication](authentication.md) · [Acceptance](verification.md)

## One optional address

The Rust SDK defaults to local access. An explicit Gateway address takes
a matching user token. [Local credentials](authentication.md#decision)
are resolved by the SDK. The interface uses a redacted secret type.

```rust
#[derive(Default)]
pub struct GatewayClientConfig {
    pub gateway: Option<Url>,
    pub token: Option<GatewayToken>,
}

// No address means the local Gateway.
let local = talos_sdk::connect_gateway(GatewayClientConfig::default()).await?;

// A caller can explicitly select an existing Gateway.
let other = talos_sdk::connect_gateway(GatewayClientConfig {
    gateway: Some("https://gateway.example.org".parse()?),
    token: Some(user_access_token),
}).await?;
```

Both clients implement the existing [`talos_sdk::GatewayClient`](../../talos-rs/crates/gateway/sdk/src/contract.rs#L183).
The CLI passes `--gateway URL` and an explicitly supplied user token
as a pair. Reject partial pairs. It never
constructs HTTP requests, selects a transport or resolves a Session.

| Input | SDK behavior |
| --- | --- |
| Both fields omitted, `TALOS_GATEWAY_URL` present | Use only the launching host's [local endpoint](#local-default). Never retry another address. |
| Both fields omitted, no host variables | Use the unique running local host in the effective Talos profile. |
| System token without the injected URL | Fail before discovery or any credential use. |
| Explicit origin and user token | Connect only to that address, including another local port or a remote HTTPS Gateway. Ignore both injected variables and local discovery. |
| Invalid address | Reject before connecting or reading an upload. An empty supplied value is invalid. |
| Unavailable, incompatible or unauthorized host | Return the SDK error for the selected destination. Never try another origin, start a host or redirect a write. |

Validate explicit origins with the [existing SDK rules](../../talos-rs/crates/gateway/sdk/src/app_server/request.rs#L198).
Require HTTPS except for loopback HTTP. Reject userinfo, non-root paths,
query strings and fragments. Keep redirects disabled. An explicit URL
does not authorize sending a cached credential. Pin the destination for
the command, including retries, downloads and automation observation.
Never take an address from a repository, Session ID, artifact metadata or
generated Skill text. Avoid a second CLI config file or implicit remote
environment override.

## Reuse the SDK and host

The [SDK facade](../../talos-rs/crates/gateway/sdk/src/lib.rs#L28) already
exports a common contract. Both [AppServerClient](../../talos-rs/crates/gateway/sdk/src/app_server/gateway.rs#L7)
and [EmbeddedServerClient](../../talos-rs/apps/sdk-embedded/src/gateway.rs#L23)
implement it. Keep the existing constructors for other clients.

- Reuse [typed request dispatch](../../talos-rs/crates/gateway/sdk/src/app_server/request.rs#L53),
  [HTTP serialization](../../talos-rs/crates/gateway/sdk/src/app_server/request.rs#L297),
  file transfer and error handling. Factor the HTTP path so a direct
  Gateway address needs no caller-supplied Computer ID. Keep
  `connect_computer_http` for callers explicitly selecting a Computer.
  Preserve command-specific `--node` and `--computer` as typed arguments.
- [App-server](../../talos-rs/crates/app/talos-base/src/lib.rs#L358) and
  [HTTP dispatch](../../talos-rs/crates/gateway/http/src/server/app_request.rs#L118)
  already share `TalosApplicationAdapter`. Keep the existing Gateway,
  Service, authorization and public protocol. Add no CLI-specific router,
  duplicate method list or second SDK.
- The [Server listener](../../talos-rs/crates/app/talos-base/src/server_runtime.rs#L191)
  can serve an explicit URL today. Desktop owns its stdio channel.
  TUI and Exec use [in-process access](../../talos-rs/apps/tui/src/main.rs#L96).
  The optional [relay router](../../talos-rs/crates/app/talos-base/src/application_runtime.rs#L225)
  is an in-memory router. A separate CLI process still needs a reachable
  endpoint. [Spawning another app-server](../../talos-rs/crates/gateway/sdk/src/app_server.rs#L134)
  would create a different runtime.

## Local default

After binding the local Gateway, the host injects its actual origin in
`TALOS_GATEWAY_URL`, for example `https://127.0.0.1:43127`. The SDK reads
it only when no explicit configuration was supplied. Use the same
Gateway router and runtime for Desktop, TUI, Exec and Server. A host
with only stdio or embedded access must expose that router locally
before advertising publication. Prefer an existing private listener.
Never expose system authorization on a public listener.

Accept only a literal loopback origin with a concrete port in this
variable. Apply the explicit origin checks above and bypass ambient HTTP
proxies. An empty or invalid value fails closed. The host sets the value
after processing user configuration. Treat it as an address hint.
Verify the issuing runtime before sending any credential, including
after a port is reused. A loopback address alone cannot prove ownership.
Require the system token for an attached Server harness. If either
part is missing, never substitute an operator login. A personal host
uses the current profile's Home login only when accessible and verified.

Stage 4 controlled callers share the host profile's public registration
directory. The Server path reads registration and lock files only.
It never reads the operator login. For a custom profile, Stage 5 must
preserve the trusted registration location or suppress publication when
the approved sandbox cannot access it. Do not relax TLS verification.

A stale binding fails even if another host is running. For an ordinary
shell use a unique compatible local host in the current profile. If several
are available, report ambiguity and allow an explicit address. Never scan
other profiles or guess a port. [Rust defaults](../../talos-rs/crates/infra/config/src/domains/network.rs#L22)
and the [packaged listener](../../conf/talos.yaml#L29) already differ.
Neither a wildcard bind address nor `connections.base_url` identifies the
local Gateway. Closing a client never stops the host.

Each host binds an ephemeral IPv4 loopback TLS listener. A locked
`run/gateways/<uuid>.json` entry under the active Home advertises the
port, public certificate and host kind. The SDK ignores unlocked entries,
disables proxies and redirects for this connection, and trusts only that
certificate. The signing key stays in memory. The [private listener](../../talos-rs/crates/gateway/http/src/server/app_request.rs#L21)
currently accepts `POST /v1/app/request`. It matches the current cached
token and Cloud origin and verifies the user through the host's AuthService.
The [SDK](../../talos-rs/crates/gateway/sdk/src/connection.rs) currently
rejects system credentials on this path.

Stage 4 adds only `POST /v1/artifacts`, `GET /v1/artifacts` and the
existing `GET /v1/files/{fileId}/content` to this local allowlist for
the new CLI operations. Reuse the public handlers with local authentication.
Only the local Server's publish route can authenticate the system actor.
Keep generic dispatch, list and download on user credentials. Preserve
certificate pinning and local routing. User bootstrap remains confined
to explicit HTTP connections. Harness injection follows in Stage 5.

## API coverage

- `talos status` uses the existing [Gateway count](../../talos-rs/crates/gateway/core/src/session.rs#L15)
  exposed as `session/count` with empty input and `{count}` output.
  Preserve [owner and primary scope](../../talos-rs/crates/orchestration/service/src/sessions/service.rs#L47)
  and [read-only exclusions](../../talos-rs/crates/orchestration/store/src/session/store.rs#L745).
  The [profile aggregate](../../talos-rs/crates/orchestration/store/src/execution/profile.rs#L158)
  has different eligibility rules.
- [Stage 4](stage-4.md) adds [artifact publish and list](commands.md#artifact-publication).
  Download uses the existing File API. Bytes flow between the CLI machine
  and the selected Gateway. Neither end interprets the other's local path.
  All other commands use the [current typed operations](../../talos-rs/crates/gateway/app-protocol/src/manifest.rs)
  subject to [host capabilities](design.md#automation-ownership).
