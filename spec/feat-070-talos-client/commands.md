# CLI and Talos Skill

[Design](design.md) · [Account and Session targeting](execution.md) · [Acceptance](verification.md)

## Commands

The single `talos` executable keeps [two local execution modes](design.md#dispatch).
All other public commands use the Gateway API, including existing
management commands. See [command migration](design.md#command-migration)
and [automation ownership](design.md#automation-ownership) for host
requirements.

```sh
talos status
talos --gateway http://127.0.0.1:8080 --token-stdin status < "$TOKEN_FILE"
talos --gateway https://gateway.example.org --token-stdin models --format json < "$TOKEN_FILE"
```

For an explicit Gateway, use `--gateway URL --token-stdin` on API
commands. Supply a user access token through a pipe or a protected input
file. Reject incomplete pairs and overrides for TUI or Exec. Read only
when requested, without echo or interactive prompts. [The SDK](gateway.md#one-optional-address)
reads the host's `TALOS_GATEWAY_URL` automatically. Server harnesses also
receive the shared [system token](authentication.md#server-and-harness-contract).
Never interpolate either value into a command.

### Artifacts and Files

```sh
# Publish to a Talos Session
talos artifacts publish --session s7 -- ./chart.png

# Exact ACP native ID, optionally qualified by provider
talos artifacts publish --acp-session native7 --provider codex -- ./report.pdf

talos artifacts list --session s7 --json
talos files download file9 --output ./download.pdf
```

A publish reads a file on the CLI machine and sends bytes to the selected
Gateway. A download writes a new file on the CLI machine. The Skill uses
the local default. Never derive an override from model-generated content.

Missing credentials, an unreachable host or a sandbox denial return exit 1
with an actionable diagnostic. Never start an embedded runtime, open a
browser, prompt for credentials, inspect the Session database or try another host.
Keep TUI and Exec login behavior and existing successful output formats.

## Session selection

These targeting rules apply to `artifacts publish` only. For `artifacts list`,
`--session` is an optional Talos Session filter. An unfiltered list shows the
caller's library. Download takes a File ID. Neither operation needs a live Turn.

| Input | Target sent to Gateway |
| --- | --- |
| `--session ID` | `{"kind":"talos","sessionId":"s7"}` |
| `--acp-session ID`, optional `--provider ID` | `{"kind":"acp","nativeSessionId":"native7","providerId":"codex"}`. Omit the provider when unknown. |
| Missing or conflicting targets | Fail locally with usage help before opening the file or contacting the Gateway. |

Every publish requires exactly one of `--session` or `--acp-session`.
Reject empty IDs and `--provider` without `--acp-session`.
[Service](execution.md#server-side-resolution) targets the writable
Session directly. There is no `--turn` option. Never infer a target
from the environment, cwd or recent activity.
The CLI passes native IDs unchanged. It never queries a mapping first.

## Artifact publication

Use the [FEAT-069 public write operation](../feat-069-session-artifacts/design.md#public-api-contract),
`client.artifacts.publish(request, bytes)`, Rust `GatewayClient::publish_artifact`,
RPC `artifact/publish` and HTTP `POST /v1/artifacts`. Add the method to
the [manifest](../../talos-rs/crates/gateway/app-protocol/src/manifest.rs)
with Rust, embedded and both TypeScript SDK implementations. Use the
[same byte-oriented SDK pattern as Files](../../talos-app/ts-sdk/packages/core/src/client.ts#L463).
Use multipart `metadata` and `file` over HTTP, `request` and `dataBase64`
over JSON-RPC, and bytes through the embedded adapter. No separate upload
followed by a client-side association step.

```json
{
  "target": {"kind":"acp","nativeSessionId":"native7","providerId":"codex"},
  "clientRequestId": "req_72",
  "filename": "report.pdf",
  "title": "Quarterly report"
}
```

Require target, safe basename and stable request ID. Optional `--title`
is plain text up to 160 characters. An optional `--group` sets
`deliveryGroup`, a short opaque label for related files within the same
caller scope, owner, Computer, Session and generation. Each file commits
independently. A group grants no access. Optional `--request-id` supports
retries against the same Gateway across CLI invocations. Otherwise the SDK
caller generates an ID once and reuses it on transport retry. The local path stays local.
Accept only a bounded readable regular file, relative or absolute, with
no directory expansion, links, devices, glob discovery or remote fetches.
Respect existing filesystem policy and reject a changing source. Never send
an owner, Project, Agent, permission mode, object key or source path.

[The server](execution.md#server-side-resolution) resolves and authorizes
the target and commits one revision. An exact, authorized retry with the
same request ID returns the same result, including after a lost response
or a change in native binding. See [replay rules](execution.md#publication-and-replay).

```json
{"status":"published","clientRequestId":"req_72","sessionId":"s7","artifactId":"art_5","revision":1,"fileId":"file9"}
```

Success means the revision is archived. The caller can report delivery
immediately. Never delete the source or wait for a Turn event. The
authorized owner can immediately list the revision and open `file9`
through existing File preview or content APIs. The system credential
grants publication and exact replay only.

`talos artifacts list` accepts optional `--session ID`, `--cursor`,
`--limit` and `--json`. Optionally restrict the result to `--project ID`
or `--without-project`. Map filters
to [artifact/list](../feat-069-session-artifacts/design.md#public-api-contract).
`talos files download FILE_ID --output PATH` reads authorized File content
into a new local file. Preserve existing attachment uploads.

For publish, exit 0 prints one JSON result, 2 means invalid usage, and
1 reports a safe SDK or file error. Preserve the request ID on uncertain
transport failures by printing it to stderr for `--request-id`. Do not
retry with a new ID or prompt for account login
inside an Agent. If existing policy requires a decision, surface the normal
policy outcome. No extra Agent approval queue.

## Talos Skill

Stage 5 uses the existing built-in Skill lifecycle. The CLI remains
one `talos` executable backed by `talos-cli`. Feature Skills are independent
and shared across Kernel, Claude Code, Codex, Agy and Pi.

| Owner | Responsibility |
| --- | --- |
| Talos Client | Route ordinary commands through `Mode::Gateway`. Reuse SDK discovery and user or system authentication. Supply the executing Session context on activation. |
| Shared Skills infrastructure | Extend [PluginManager's system resources](../../talos-rs/crates/action/plugin/src/manager/system_skills.rs) and reuse the [catalog](../../talos-rs/crates/action/skills/src/catalog.rs), [state](../../talos-rs/crates/action/skills/src/state.rs) and [LocalSkillProvider](../../talos-rs/crates/action/skills/src/prompt.rs). |
| Artifacts | Provide `artifacts/SKILL.md` and delivery criteria. Use `talos artifacts publish`, `talos artifacts list` and `talos files download`. |
| Swarm | Own `swarm/SKILL.md`, orchestration criteria, commands and domain APIs. Dispatch restricted role calls to the SDK's private one-use local channel before Gateway discovery. Never fall back to ordinary Gateway credentials for roles. |

### System Skill resources

Keep one source directory under [`talos-skills/builtins`](../../talos-rs/crates/action/skills/builtins).
Each child contains a single `SKILL.md`. The existing `goal` and `loop`
directories stay in place. Add `artifacts` and `swarm` alongside them
as their respective features ship. No second repository root or per-host
copies are needed.

Generalize the [compiled resource list](../../talos-rs/crates/action/skills/src/system.rs)
to expose name and embedded contents independently of `AutomationMode`.
Let PluginManager enumerate that list under the existing lock into
[`$TALOS_HOME/plugins/skills/.system`](../../talos-rs/crates/action/plugin/src/state.rs).
Keep the protected Goal and Loop selectors and authorization rules.
Being a System Skill grants neither automation entry nor API permissions.
Test the registry against the bundled directories and front matter so
missing, duplicate or misnamed resources are caught at build verification.

The [official Browser](../../talos-rs/crates/action/plugin/src/manager/official.rs)
is a [pinned MCP package](../../build/plugins/official-mcp.json). Its
manifest, dependencies and provisioning belong to the MCP installer.
A future browser workflow Skill could reference the available tools
without installing or enabling them. Marketplace Skills such as
`talos-api` and external roots remain under their existing ownership.

### On-demand delivery

Bundle one resource per feature in the managed read-only system root.
Use existing enablement and discovery rules. Leave Project, user and
provider files untouched. No per-feature installer, switch or loader is
needed. Discover metadata first. Load the selected body once on demand.
Select the managed document through a typed Skill selection or an
`$artifacts` mention in the current input. Both use the catalog's selector
and deduplication rules. A typed selection pins the mention to a
canonical path. A plain mention uses Project, Plugin, External, then
System precedence. The Web composer already inserts the mention when
a user chooses a regular Skill from the slash or dollar menu. That
text alone carries no path. Automation commands retain their existing
service-side authorization. A host that offers delivery or retrieval can
supply that selection explicitly. File creation, file extensions and
ordinary prose do not trigger a directory scan or upload. The user
must request delivery of the file.

The [bundled instructions](../../talos-rs/crates/action/skills/builtins/artifacts/SKILL.md)
are the single source for the workflow. Keep the CLI examples in that
resource independent of credentials and Session IDs.

Kernel uses its existing Skill provider. For managed ACP adapters
(Claude Code, Codex, Agy and Pi), Talos owns the private System root.
The [ACP projection](../../talos-rs/crates/agent/provider-acp/src/prompt/skills.rs)
uses the same provider and prompt renderer. It sends the selected body
once as host context outside the reusable Workspace revision. On an
initial message the Harness checks typed selections before admission.
Live inputs retain the text and files contract. Both providers resolve
portable mentions for model input and retain the original user text. Do not copy resources into vendor directories.
Native project and user Skills remain with each adapter.

Only enabled, read-only System documents registered for portable use
and matching the bundled contents qualify for ACP. Explicit selections
must resolve to the requested name and path. Ordinary mentions follow
catalog precedence. A shadowing user document cannot receive a host
publication example. Goal and Loop keep their automation entry checks.
The [host](execution.md#explicit-session-reference) supplies the executing
Session example only for an active `artifacts` document with an attached
Gateway and publication enabled. Sandbox policy still applies.
