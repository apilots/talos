# Talos Client and the Gateway API

**feat-070 · Draft · 2026-12-27** · [Registry](../REGISTRY.md) · [Baseline 2f4536f90](https://github.com/apilots/talos/commit/2f4536f90bcd6628d3b7776d399ac627ec0b03fb)

## Implementation status

Stages 1–3 implement management commands, local attachment, explicit
user tokens and observation of host-owned automation. [Migration and
verification](verification.md#management-command-migration) cover this
change. [Stage 4](stage-4.md) has passed local acceptance for publication, listing,
download and Server authentication. Stage 5 adds harness injection and
the built-in `artifacts` Skill through the shared Skill lifecycle. Stage 6 verifies real harnesses and sandboxes.

## Decision

Keep **one installed command, `talos`**. Extract **`talos-cli` as a Rust
library** from the existing terminal application. The TUI package depends on
the library and keeps its interactive and non-interactive entry points.
No second executable, compatibility subprocess, daemon or MCP server is needed.

Use one match on parsed arguments. `talos` and `talos tui` launch the
interactive host. `talos exec` runs one non-interactive Turn. Every other
public subcommand, existing or new, calls the Gateway API. Only the
first two modes start an execution runtime. No mode implicitly starts
a Goal or Loop.

Talos Client is a **lightweight consumer of the existing Rust SDK**.
With no address, `talos status` connects to the local Gateway.
`talos --gateway https://gateway.example.org --token-stdin status`
selects that Gateway
for this invocation. Both execute the same typed SDK call sequence.
A nested `talos artifacts publish --session s7 -- ./chart.png` uses the launching
host by default, including inside `talos exec`.

The address chooses a Gateway. A Talos Session ID or an exact ACP
reference selects the destination within its scope. The Gateway resolves
the reference and enforces permissions. [Authentication](authentication.md)
uses the personal Home login locally, a supplied user token for an
explicit URL, or one Server-managed `TALOS_SYSTEM_TOKEN` shared by
trusted harnesses. Every host supplies `TALOS_GATEWAY_URL` to its
harnesses. Server also supplies the system token. One Server is one
trust boundary. Publish always takes an explicit Session reference.
Service authorizes the [persisted Session](execution.md#server-side-resolution).
A successful publish archives one immutable revision immediately. Its
File is already readable by the authorized owner, even while the Agent
is still working. Publication has no Turn argument, running requirement
or completion hook. A later cancellation cannot undo the archive.

[Sandbox support](verification.md#sandbox-support) depends on normal
tool permissions. A denied connection leaves the file local.

| Contract | Scope |
| --- | --- |
| [Gateway configuration](gateway.md) | Local default, explicit URL, existing SDK and remaining API gaps |
| [Authentication](authentication.md) | Credential selection, shared Server token and Session ownership |
| [Library and command migration](#library-boundary) | Dependency direction, existing behavior and host responsibilities |
| [Agent execution](execution.md) | Caller identity, permissions, process reuse, delivery and recovery |
| [CLI and Talos Skill](commands.md) | Commands, provider integration, responses and examples |
| [Rollout](verification.md) | Compatibility checks, real provider probes and release order |

## Current implementation

[1ab9e925b](https://github.com/apilots/talos/commit/1ab9e925b10cea9f58497760076e85debc893d95)
merged a separate CLI into the terminal app. Stages 1–3 kept the
[`talos` binary](../../talos-rs/apps/tui/Cargo.toml) there and extracted
the [API library](../../talos-rs/apps/cli/src/lib.rs).
[Startup](../../talos-rs/apps/tui/src/main.rs) separates local execution
from Gateway commands. All Stage 4 commands use the Gateway branch.

Follow the [SDK architecture](../../docs/architecture/CLIENT_ARCHITECTURE.md).
The [Rust SDK](../../talos-rs/crates/gateway/sdk/src/contract.rs),
[embedded SDK](../../talos-rs/apps/sdk-embedded/Cargo.toml) and
[TypeScript TalosClient](../../talos-app/ts-sdk/packages/core/src/client.ts)
remain product clients. The CLI is a consumer. Existing `files.upload` accepts
user file bytes. That call alone establishes no execution provenance.

## Library boundary

Keep `talos-rs/apps/cli` in the [workspace](../../talos-rs/Cargo.toml) as
package `talos-cli`, imported as `talos_cli`, with a library target only.
Leave `[[bin]] name = "talos"` in `apps/tui`. No `talos-client` SDK fork.

```text
apps/tui (talos binary)
  |-- interactive TUI -> existing embedded host
  |-- exec -> existing non-interactive execution host
  +-- all other public commands -> talos-cli -> talos-sdk -> selected Gateway
```

### Dispatch

Keep the [internal `--browser-mcp` entry](../../talos-rs/apps/tui/src/main.rs#L49)
before normal parsing. It is a private re-entry point of the bundled
browser tool. Help, version and invalid input exit during parsing without
opening a connection or preparing a home.

```rust
// Composition root in apps/tui, after the internal re-entry check.
match talos_cli::parse(args)? {
    Mode::Tui => run_interactive().await,
    Mode::Exec(cmd) => run_exec(cmd).await,
    Mode::Gateway(command) => {
        let config = gateway_config(command.gateway.as_deref(), stdin)?;
        let mut client = talos_sdk::connect_gateway(config).await?;
        talos_cli::run_api(command, &mut client, &mut stdout).await
    }
}
```

[Dispatch](../../talos-rs/apps/tui/src/main.rs) replaces the old product-only startup.
Do not classify commands by read/write, provider or automation action.
The API arm runs **before** `LocalProduct::Tui.enter()`. It acquires no
home lease, runs no migrations, opens no SQLite files, starts no product
runtime or provider, and never calls `ensure_authenticated`. Closing the
connection leaves the host running. A new public subcommand belongs to
this arm by default and must declare its typed API operations.

- **`talos-cli` library.** Own non-exiting [Clap parsing](../../talos-rs/apps/cli/src/types.rs),
  validation, typed [SDK calls](../../talos-rs/crates/gateway/sdk/src/contract.rs#L183),
  model selection and output formatting with injected stdout/stderr.
  Return structured results. No dependency on TUI, execution internals,
  Service, storage or `process::exit`.
- **Terminal host.** Own process exit, signals, logs and lifecycle.
  Keep interactive rendering, slash commands and the Exec implementation
  in the terminal package. Use shared argument types without importing
  the TUI's `GatewayClient` into the library. Only TUI and Exec retain
  embedded startup, `LocalOnly` registration, version gates, login,
  ownership, cancellation and runtime shutdown.
- **SDK and Gateway.** The [SDK](gateway.md#reuse-the-sdk-and-host)
  owns destination selection and transport. Service owns authorization,
  Session resolution, idempotency and progression. No command can boot a
  replacement Gateway or use the product-only runtime as a fallback.

### Command migration

| Public entry | Mode | Behavior |
| --- | --- | --- |
| `talos`, `talos tui` | TUI | Interactive owner `Tui`, existing slash commands and explicitly selected foreground work |
| `talos exec` | Exec | Owner `Exec`, one Turn, existing streams, flags, exit codes and exports |
| `talos status`, `talos models` | Gateway | Authorized Session count and model catalog, existing text and JSON formatting |
| `talos session list/info/set-model` | Gateway | Session list, get and patch with catalog resolution |
| `talos plugin …` | Gateway | Existing typed plugin, marketplace and installation requests |
| `talos goal …`, `talos loop …` | Gateway | Explicit actions and snapshots, observe the returned object where the command used to wait |
| `talos automation …` | Gateway | List automations and manage the host's own built-in jobs |
| `talos artifacts publish`, `talos artifacts list` | Gateway | Submit a chosen file or query revisions via FEAT-069 |
| `talos files download` | Gateway | Authorized File read and create-new output |

Keep command spellings, arguments, successful stdout formats and exit
semantics. Preserve `exec` metrics on stderr, create-new transcript, event
and trajectory files, the last JSON line, pending input and Session-held
behavior. The [single Turn path](../../talos-rs/apps/tui/src/cli/mod.rs#L193)
does not parse interactive slash commands. Text such as `"/loop …"` in
an Exec prompt stays user input.

**Compatibility change.** Standalone management commands now require a
reachable Gateway. Even `talos status` fails promptly if no local
host is running and no address was supplied. Scripts can run beside
Desktop, Server, TUI or an active Exec host, or supply `--gateway` and a token.
Document this in the installer and release notes.

### Automation ownership

[Interactive commands](../../talos-rs/apps/tui/src/commands.rs#L37) such
as `/goal`, `/loop` and `/automation` stay in TUI. Opening TUI does not
select existing work for automatic progression. Keep its
[foreground handling](../../talos-rs/apps/tui/src/automation/foreground.rs#L291)
for explicitly registered targets. Exec never becomes a scheduler.

The [standalone CLI](../../talos-rs/apps/cli/src/automation.rs) observes
the receipt and never advances the host's automation. Never expose
[`advance_foreground_automation`](../../talos-rs/crates/orchestration/service/src/automation/goals_facade.rs#L77)
over HTTP. The Service restricts it to trusted foreground callers.

1. Reuse [automation operations](../../talos-rs/crates/gateway/http/src/server/automation.rs)
   for explicit actions. Desktop and Server already
   [enable Session scheduling](../../talos-rs/crates/app/talos-base/src/application_runtime.rs#L209).
   The host must authorize the target and confirm it can progress the
   requested operation **before mutation**. Reject unsupported starts or
   resumes without creating an idle object. TUI and Exec listeners do
   not acquire a scheduler by exposing the API. A TUI slash command is
   independent of an external CLI request.
2. Preserve [foreground wait behavior](../../talos-rs/apps/cli/src/automation.rs)
   for `goal start`, `goal resume` and `loop start`. Print the result once,
   then observe only the exact returned or resumed object via bounded
   polling of `automation/read`. Check immediately, then every two seconds.
   Check [matching admitted work](../../talos-rs/apps/tui/src/automation/foreground.rs#L42)
   via `session/active_turn` before reporting completion. Never resubmit to poll.
3. Ctrl-C stops observation. It leaves accepted host work running.
   Use explicit pause or stop to change that work. A disconnected CLI
   reports loss of observation and never restarts or transfers the job.
   Other actions return after the API response. Built-in jobs follow the
   same selected host capability and ownership checks.

## Domain ownership

| Area | Client responsibility | Authority |
| --- | --- | --- |
| Files | Reuse normal upload, download and preview methods in product clients | FileService owns bytes and access |
| [Session Artifacts](../feat-069-session-artifacts/design.md) | Submit one chosen file, return saved IDs, list and download with user credentials | Artifact service owns Session resolution, policy, origin, publication and retention |
| [Agent Work](../feat-067-agent-work/design.md) compatibility | Leave room for a future `talos agents send` under that feature's own contract | A human send uses the authenticated user. Internal coordination stays inside Service. An Agent shell cannot impersonate a peer. |

This proposal does not change Agent Work, delegate tasks, create a public
Agent credential, or turn all user commands into Agent tools. Existing
attachments remain ordinary authorized Files. An authorized reference to a
published revision can travel with a result without copying bytes or changing
the producer. Keep a private execution's unselected files private.

[FEAT-069](../feat-069-session-artifacts/design.md#public-api-contract)
owns the wire contract and publication semantics. This spec owns the
[command surface](commands.md#artifact-publication), SDK access and
caller authentication. Enable the commands when the owning host supports
publication and the corresponding reads.
