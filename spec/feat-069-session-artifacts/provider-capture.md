# Publishing through Talos Client

[Design](design.md) · [Eligibility](capture.md#eligibility) · [Live baseline](live-acp.md) · [Acceptance](verification.md#provider-evidence)

## Artifacts Skill

Use the [FEAT-070 Skill lifecycle](../feat-070-talos-client/commands.md#talos-skill).
Stage 5 bundles one native `artifacts/SKILL.md` for Kernel, Claude Code,
Codex, Agy and Pi. Load the enabled body on explicit selection or an
`$artifacts` mention for delivery or retrieval. Repository edits and tool output alone do
not activate it. Keep credentials and live IDs out of the resource.
Use the existing `talos` executable backed by `talos-cli`.

```sh
talos artifacts publish --session s7 -- ./chart.png
talos artifacts publish --acp-session native7 --provider codex -- ./report.pdf
```

These illustrate alternative targeting modes. Publish each file once.
Ordinary edits, local demos, terminal output, screenshots used for observation
and incidental file links do not trigger the command. If a provider omits
publication, users retain live preview and [manual saving](capture.md#user-save).

## Session targeting

Use a single typed `target` in the public `artifact/publish` API. The SDK
passes it unchanged. The FEAT-070 CLI defaults to the launching host's
local Gateway. An explicit `--gateway URL` selects the destination for
this invocation. The selected Gateway authenticates the caller, checks
Session access and resolves the reference. Never switch destinations
on failure or treat an address as permission to reuse credentials.
Neither the CLI nor the Skill opens the execution database. Other product
clients retain their existing authenticated access and preview paths.

| CLI source | API target |
| --- | --- |
| `--session s7` | `{"kind":"talos","sessionId":"s7"}` |
| `--acp-session native7 --provider codex` | `{"kind":"acp","nativeSessionId":"native7","providerId":"codex"}`. Provider is optional for unique mappings. |

Require exactly one explicit Session reference for every publication.
Never infer a target from the environment, cwd or last activity. Load
the writable persisted Session, even when idle. Resolve native IDs through
current [ACP bindings](../../talos-rs/crates/common/agent-protocol/src/acp_binding.rs#L14)
on the server. Require one exact authorized match. Pin the canonical
Session and recheck generation and binding at commit. Never enqueue a
message, steer, start a Turn or infer authorship from a running Turn.

With the Skill active and publication available, the host supplies the executing
Talos Session ID in the current command example on all four harnesses.
Use the native option only with an independently known exact binding.
All hosts supply `TALOS_GATEWAY_URL` to their harnesses. Server also
supplies `TALOS_SYSTEM_TOKEN`. Never pass Session or Turn IDs in the
environment. A sandbox may still require ordinary tool approval. On denial,
keep the file local and report that it was not delivered. The earlier
[live probes](live-acp.md) measured file signals only.

## Public API

Use `client.artifacts.publish(request, bytes)`, Rust
`GatewayClient::publish_artifact`, RPC `artifact/publish` and HTTP
`POST /v1/artifacts`. Send one Session target, stable
`clientRequestId`, safe `filename`, optional `title` and `deliveryGroup`, and file bytes.
Use the Files transport pattern, multipart metadata and file over HTTP
and request plus dataBase64 over RPC. No local source path leaves the CLI.

Use FEAT-070 authentication. Personal clients reuse Home login. An explicit
Gateway needs a matching user token. Each Server forms one trust boundary.
Its harnesses share the system token and can explicitly target any eligible
Session on that Server, including another owner's. The issuing Gateway
authenticates a system caller and resolves the owner from the authorized
writable Session. Session IDs alone grant no access. Apply existing Session,
Project, upload and export permissions. No per-Session token or extra
approval is required for permitted operations.

The server stores the selected context and authenticated actor. The target
does not prove which process created the bytes. The [commit protocol](persistence.md#commit-protocol)
returns the [published result](design.md#publication-result) once the
owner can list and read the saved revision. Reuse the same request ID,
target, metadata and bytes on retry. Preserve the original file on failure.
A lost response never requires waiting for the Agent to finish.
