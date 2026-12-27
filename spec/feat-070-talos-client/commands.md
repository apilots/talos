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
Reject empty IDs and `--provider` without `--acp-session`. Only the Session
is supplied. Service binds its current running Turn at first admission,
following [Steer targeting](execution.md#server-side-resolution). Never
infer a target from the environment, cwd or recent activity.
The CLI passes native IDs unchanged. It never queries a mapping first.

## Artifact publication

Propose **one public write operation** shared with FEAT-069,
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
owner, Session and Turn. It grants no access. Optional `--request-id` supports
retries against the same Gateway across CLI invocations. Otherwise the SDK
caller generates an ID once and reuses it on transport retry. The local path stays local.
Accept only a bounded readable regular file, relative or absolute, with
no directory expansion, links, devices, glob discovery or remote fetches.
Respect existing filesystem policy and reject a changing source. Never send
an owner, Project, Agent, permission mode, object key or source path.

[The server](execution.md#server-side-resolution) resolves and authorizes
the target. It binds the authenticated scope, Computer and request ID
to one owner, canonical target, generation, Turn, metadata and body digest. Reuse
returns the original authorized result. Conflicting reuse fails. A lost
response after settlement must resolve through the prior request record
before looking for a new active Turn. Never reassign it on ID reuse.

```json
{"status":"accepted","clientRequestId":"req_72","receiptId":"rc_9"}
```

Return `accepted` only after the complete validated bytes are secured
for settlement. Never delete the source or advise cleanup based on this
receipt alone. Only a committed output
has a saved `artifactId`, revision and `fileId`. Read these through
`artifact/list` after successful completion. `talos artifacts list` uses
normal product filters and cursor paging. Download uses authorized File
content with a create-new destination. Preserve existing attachment uploads.

For publish, exit 0 prints one JSON receipt, 2 means invalid usage, and
1 reports a safe SDK or file error. Preserve the request ID on uncertain
transport failures. Do not retry with a new ID or prompt for account login
inside an Agent. If existing policy requires a decision, surface the normal
policy outcome. No extra Agent approval queue.

## Talos Skill

Use **one shared Skill named `talos`** at
**`~/.agents/skills/talos/SKILL.md`** on the executing Computer. Document
CLI usage and targeting once for all Providers.
A dedicated workflow such as [Swarm](../feat-068-swarm-agent-teams/design.md)
can ship its own Skill for coordination and refer to this contract.
Keep changing IDs and credentials out of both documents.

The [configured root](../../talos-rs/crates/infra/config/src/domains/plugins.rs#L108)
and [shipped configuration](../../conf/talos.yaml#L117) already discover
this directory read-only. Ship one versioned Skill resource with the
`talos` bundle. Add an explicit `--talos-skill` option to the
[installer](../../deploy/install/install.sh) to install or upgrade the file
for the executing user. Replace only an unmodified previously installed
version. Preserve unknown or edited files, report conflicts and offer the
packaged path. Ordinary startup never writes to a Project, provider settings
or shared Skill root. Respect disabled entries and configured limits.

```markdown
---
name: talos
description: Use the Talos CLI to work with the current session and deliver requested files.
---

Use only the current host example and its exact `--session` value.
Ignore examples from older messages and parent sessions.
If no reference is available, keep the file local. Never guess a
Session ID or look for credentials.

If the sandbox blocks the local connection, use the harness's normal
one-command approval flow when offered. Retry the same command once
after approval. Preserve any request ID returned on failure. If denied
or unavailable, report the local file and stop. Never change permissions,
switch endpoints or inspect the environment.

Publish only files the user wants delivered. Leave code edits, local demos,
helper scripts and intermediate results in place. A local preview does not
require publication. An accepted receipt means the bytes are pending final
commit. Report errors accurately and keep the original available on failure.
```

Kernel loads the configured Skill through its existing path. For ACP
choose a single delivery mode per adapter version and configuration.

- Use native discovery when it has been verified to load the enabled file.
  Do not also inject its contents.
- For verified absence of native discovery, include the bounded enabled
  text once through the [ACP prompt builder](../../talos-rs/crates/agent/provider-acp/src/prompt/mod.rs),
  outside cached Workspace instructions. Preserve the existing rejection
  of Kernel Skill selection in [ACP input](../../talos-rs/crates/agent/provider-acp/src/prompt/input.rs).
- If discovery is uncertain, the file is missing, disabled or shadowed,
  skip both Skill injection and the host's command example. Never restore
  a disabled Skill through a prompt. The [host](execution.md#explicit-session-reference)
  supplies the current example only when it can publish under the active
  profile and policy. The CLI itself never constructs a prompt.
