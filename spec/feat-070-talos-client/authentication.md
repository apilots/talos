# Gateway authentication

[Design](design.md) · [Connection settings](gateway.md) · [Session targeting](execution.md)

## Decision

Each Server is a single trust boundary. It gives its harnesses the same
**`TALOS_SYSTEM_TOKEN`** alongside [`TALOS_GATEWAY_URL`](gateway.md#local-default). Kernel, Claude Code, Codex
and Agy use the same SDK and `talos` Skill. No per-Session or per-Turn
token, exchange endpoint, JWT or grant table is needed.

| Destination | Credential selected by the SDK |
| --- | --- |
| Personal local Desktop, TUI or Exec | Reuse the current Talos Home login via `CloudSessionCache`. Validate the candidate with the selected host. |
| Local Talos Server harness | Read `TALOS_SYSTEM_TOKEN` from the child environment and use it only with the verified launching Server. |
| Explicit `--gateway URL` | Require a caller-supplied user access token for that origin via the SDK or CLI `--token-stdin`. Never inherit the system token or Home login, even for another loopback address. |

Select the destination first. Missing or rejected credentials fail without
trying other sources, opening a browser or reading the operator's login.
Only user tokens can bootstrap an identity via `/v1/user`. Never forward
a system token to Cloud, Relay, account bootstrap or an explicit URL.

## Server and harness contract

1. Generate one opaque, high-entropy secret in memory at Server startup.
   Replace it on restart and relaunch managed harnesses with the new
   value. Never embed a universal constant in a binary or config file.
2. Supply both values in the child environment at the [actual launch boundary](execution.md#environment-and-provider-support).
   Keep the Server process environment unchanged. Discard overrides from
   Agent definitions and Projects. The CLI reads it automatically. Keep
   secrets out of prompts, Skill text, argv, traces, logs and snapshots.
3. Send the credential in the usual Bearer header over the verified
   local connection. Accept it only on the issuing Server's private
   attachment channel. Identify a distinct system actor before user lookup
   and Computer routing. Reject stale credentials locally. Exclude public
   listeners, proxies, Relay and the SDK's HTTP 401 bootstrap path.
4. Limit system calls to `artifact/publish`. New writes require an
   authorized active execution. [Exact retries](execution.md#admission-and-settlement)
   can return an existing authorized receipt after settlement without
   admitting another write. Other commands retain user authentication. No
   administrative privileges, arbitrary File reads or user-token export.

### Session ownership

The Gateway authenticates the Server system caller. Service resolves the Session
within the allowed execution scope and checks its active Turn. Reuse
[`local_session_resources`](../../talos-rs/crates/orchestration/service/src/access/resources.rs#L9)
and the existing [active resource binding](../../talos-rs/crates/orchestration/service/src/turns/resources.rs#L195).
Use persisted `record.user_id` for ownership. A Workspace namespace,
user argument or native ID cannot establish the owner. Apply existing
Session, Project and export policy. Record the system caller separately
from the Session owner. [Settlement](execution.md#admission-and-settlement)
still decides when the output is saved.

**Trust boundary.** Every process that reads this environment value has
the same system authority. A shared token cannot distinguish users or
prove which Session invoked the CLI. A holder can target any eligible
active Session on this Server, including another owner's Session.
This is intentional. No per-user trust switch or additional confirmation
is required. Deploy separate Server instances for separate trust domains.
A system caller has no authority on a different Server.

## What existing clients do

Source baseline `2f4536f90`. The system-token path above is proposed.

| Path | Credential source and verification |
| --- | --- |
| Desktop and app-server | The [controller](../../talos-app/desktop/src/app-server-controller.ts#L73) asks app-server for the saved session. [Login](../../talos-rs/crates/gateway/app-server/src/application/dispatch.rs#L46) requests local persistence. The [stdio client](../../talos-app/ts-sdk/packages/app-server/src/stdio.ts#L171) attaches actor credentials. [App-server](../../talos-rs/crates/gateway/app-server/src/runtime.rs#L556) verifies the current-user call and checks other protected calls against local identity. |
| Rust SDK over stdio | [Cache restoration defaults to off](../../talos-rs/crates/gateway/sdk/src/app_server.rs#L70). When enabled, [restore](../../talos-rs/crates/gateway/sdk/src/app_server.rs#L229) calls `auth/session/read`, creates existing-session credentials and checks the current user. The process it talks to is a child it launched. |
| TUI and Exec | [Embedded login](../../talos-rs/apps/sdk-embedded/src/gateway.rs#L46) requests local persistence. [Actor restoration](../../talos-rs/apps/sdk-embedded/src/request_context.rs#L12) calls the in-process Gateway and verifies the token. The terminal [login helper](../../talos-rs/apps/tui/src/main.rs#L134) can open a browser. |
| Server HTTP | [Web login](../../talos-rs/crates/gateway/http/src/server/auth_session.rs#L15) uses `CloudLoginPersistence::None`. [HTTP middleware](../../talos-rs/crates/gateway/http/src/server/auth.rs#L69) expects a Bearer credential. Data calls use local identity. `GET /v1/user` explicitly verifies the token and can contact the account service. |
| Rust SDK over HTTP | [The existing constructor](../../talos-rs/crates/gateway/sdk/src/app_server/request.rs#L192) takes a token and Computer ID. [On a 401](../../talos-rs/crates/gateway/sdk/src/app_server/request.rs#L255) the SDK can bootstrap identity via `/v1/user` and retry a cloneable request once. This presupposes an available token. |

The [Talos Home cache](../../talos-rs/crates/infra/auth/src/session_cache.rs#L13)
contains a credential. Its [candidate checks](../../talos-rs/crates/infra/auth/src/session_cache.rs#L69)
cover expiry and idle time. The [account service](../../talos-rs/crates/orchestration/service/src/account/service.rs#L151)
filters a read against the caller's token when present. Sharing a machine
alone does not show which account a separate process represents. In
particular, Web login alone does not populate a Server-side CLI profile.
