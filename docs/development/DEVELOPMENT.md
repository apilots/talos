# Development workflow

[Chinese](DEVELOPMENT_zh.md)

Run repository commands from the repository root. The root `justfile` executes
Rust commands in `talos-rs` and exposes shared E2E and generation workflows.

## Setup

Repository policy and release scripts require Python 3.11 or newer for standard
library TOML parsing. Keep that interpreter on `PATH` when running Git hooks.

```bash
just install-tools
just setup-git-hooks
```

Rust builds generate the Agent gRPC bindings and require `protoc` on `PATH`.
Install it with `brew install protobuf` on macOS or
`sudo apt-get install protobuf-compiler` on Debian/Ubuntu before running the
Rust checks. The Docker builder and source-build CI provision it explicitly.

Rust product builds use the public Cloud SDK pinned by the
[workspace manifest](../../talos-rs/Cargo.toml).
Isolated authentication E2E scenarios launch a configured Cloud fixture binary,
selected with `TALOS_CLOUD_SERVER_BIN` or found as `cloud-server` on `PATH`.
Public PR checks use secretless scenarios; provider-backed checks run only through
the maintainer-dispatched workflow on `main`. See
[contribution guidance](../../CONTRIBUTING.md).

Frontend dependencies are managed separately:

```bash
pnpm --dir talos-app install
```

## Commit subjects

Non-merge commits follow the Conventional Commit types and subject forms defined
in the [Release workflow](RELEASE.md#commit-subjects). Install the repository
hooks with `just setup-git-hooks`; validate the contract with
`just test-commit-messages`.

## Scoped validation

```bash
just fmt-check
just check -p talos-service
just test -p talos-service
just clippy -p talos-service
pnpm --dir talos-app --filter @talos/sdk-core typecheck
pnpm --dir talos-app check:repo
```

The [justfile](../../justfile) owns Rust checks, including Nextest. Review the
affected package before running `just fix -p <package>` for broad Rust edits. The [frontend scripts](../../talos-app/package.json)
own the order of the CI checks. Use the standalone build commands when callers
still need type checking. CI uses the checked packaging commands after
workspace typecheck. Build distributable Rust products separately to keep
Cargo feature unification from pulling Server features into personal artifacts.

### Static analysis policy

[ESLint](../../talos-app/eslint.config.mjs) and [repository checks](../../talos-app/package.json)
own frontend diagnostics. Review effect fixes against the intended connection
lifetime and verify focus/modal changes through behavior tests. Detached promises
need an identified error owner. Keep app-store composition and feature-owned
Zustand slices at their existing boundaries. Add accepted and rejected fixtures
when extending a repository check.

## Validation by delivery stage

The [pre-push hook](../../scripts/run-pre-push-checks.sh), [CI selector](../../.github/scripts/ci_impact.py)
and [CI plan](../../.github/scripts/ci_plan.py) own check selection. Review
[contribution policy](../../CONTRIBUTING.md) for external contributions and
maintainer-only validation. For documentation edits, verify links, examples,
diagrams and factual claims against their owners.

Integration tests read `CARGO_BIN_EXE_<name>` at runtime so Nextest can remap
archived executables. The [runtime image workflow](../../.github/workflows/runtime-base.yml)
builds shared Server and Worker runtime layers and a Preview APT archive for both
Linux architectures. Preview jobs restore the locked archive and install it on
the runner before checking the host sandbox. When updating these dependencies,
publish a new image version, record the manifest digest in both product
Dockerfiles or the Preview image lock as appropriate, and run both Preview
scenarios against the new pins.

The [sandbox workflow](../../.github/workflows/sandbox-base.yml)
publishes immutable versions through main or maintainer dispatch. Refresh the
version and digest together in the [sandbox lock](../../.github/sandbox-base.env)
after verifying the public image and sandbox scenarios. See the
[E2E guide](../../talos-e2e/README.md) for local and archived test inputs.

## Behavioral verification

- Cover observable behavior at the affected boundaries. Add regression coverage
  for fixes and integration coverage for changes to Agent reasoning, tools,
  context injection, Session state or runtime policy.
- Keep unit and local integration tests deterministic. Pass dependencies and
  configuration explicitly. Controlled local servers can exercise transports.
- Run the smallest real E2E scenario that covers the affected path. Record
  prerequisites and unmet checks. Manual acceptance exercises the necessary
  services and records observable results.
- Reuse fixtures and helpers. See [Rust test organization](RUST.md#test-organization)
  for assertion and layout conventions.

## Error handling

Preserve the original typed cause and add context when responsibility changes.
Return `TalosResult` within Rust. Use `ErrorCode` and typed parameters for
decisions. `InternalError` covers unclassified failures. Retryability belongs
to the owning operation or Turn. Keep tool outcomes in `ToolDispatchFailure`.
Preserve the original in-process result alongside the published terminal fact. See [TalosError](../../talos-rs/crates/infra/error/src/lib.rs).

### Public projection and presentation

Project failures through [ApiError](../../talos-rs/crates/infra/error/src/api_error.rs).
Use a specific, reviewed English reason. Keep credentials, server paths, SQL,
remote bodies and diagnostic display text private, except for the model provider
error details described under Model connection acceptance. User-requested resource
names can be included. Treat message wording as display text.

- HTTP and JSON-RPC application failures use `ApiResponse`. JSON-RPC framing
  errors retain numeric codes. Framework rejections preserve status, `Allow`
  and `Retry-After` when replacing representation headers. Once SSE headers
  are sent, use events or stream termination.
- Preserve source-owned codes through adapters and replay. Failed Turns carry
  `ApiError` and Turn-owned retryability. Product notices use the [durable Timeline](../architecture/RUNTIME_ARCHITECTURE.md#product-notices-share-the-durable-timeline).
- Decode untrusted errors once at transport or event ingress. Preserve parser
  causes privately. Electron carries plain envelopes through IPC, and the
  renderer SDK reconstructs typed errors without repeating ingress validation. See [client ownership](../architecture/CLIENT_ARCHITECTURE.md#client-ownership).
- Keep errors structured in UI state and history. Render typed descriptors
  through the existing presenter, using backend English when translation is
  missing. Show failed Turns even without assistant text. CLI and TUI render
  `to_api_error().message`.

### Reporting ownership

Call `talos_logging::report_error` once at the handling boundary. Forward existing
errors through propagation and replay without reporting them again. Keep sources,
context and native stack capture private. Business failures log at WARN and
internal failures at ERROR. Report otherwise-lost cleanup or persistence
failures separately. Discard a Result only at a documented ownership transition.

| Failure | Report owner |
| --- | --- |
| HTTP/RPC request or request-owned compaction | Request adapter |
| Background Turn or recovery | Service completion |
| Failure converted into a tool result | Agent kernel |
| Bash capture failure retained with command output | Bash runtime finalization |
| MCP startup failure retained in status | MCP runtime |
| Process, automation or output-log maintenance | Owning process or task |

### Error verification

Check the typed cause, disclosure, single report owner and affected
request/stream/history behavior. Start rejection fixtures from a valid object
and vary one condition. Add localization for an actual translated use case and
test the descriptor in both languages. Use the
[error contract check](../../scripts/check_error_contract.py), the
[frontend repository checks](../../talos-app/package.json) and
[generated artifacts](#generated-artifacts) as applicable. Real Web/Desktop
acceptance uses the [error contract scenario](../../talos-app/scripts/error-contract-e2e.py).
See [deployment upgrades](../../deploy/README.md#data-upgrades)
for protocol and migration requirements.

## Interrupted CLI evidence

`talos exec --events FILE` creates an opt-in JSONL journal of the existing
`AgentEvent` contract: lifecycle, completed message blocks, and usage updates.
Each completed record is flushed while the process runs; token deltas are not
expanded into another event protocol. This file can contain model/tool content
and needs the same access controls as `--transcript`. A hard termination can
leave a torn final line; consumers retain complete lines and explicitly record
the truncated tail. The canonical terminal `--trajectory` contract is unchanged.
Bench projects interrupted journals into ATIF marked interrupted, preserving
available usage and leaving unreported usage unknown.

## Model connection acceptance

Each built-in or custom LLM provider accepts `tls_insecure_skip_verify: true` to
skip HTTPS certificate and hostname verification for that provider. Verification
is enabled by default. Use this only for a trusted endpoint; it permits an
attacker on the network to impersonate the service and intercept requests.
The setting applies to both streamed and non-streamed model requests.

Configure each Provider under `worker.llm` with `http_timeouts` and `http_retry`. The [network configuration](../../talos-rs/crates/infra/config/src/domains/network.rs) defines defaults and the [retry tests](../../talos-rs/crates/common/llm/openai/src/request_retry_tests.rs) cover rejection boundaries. The default `http_retry.max_attempts: 6` permits five retries after the initial request for HTTP 500, 502, 503, 504 and 529 without waiting for the rejection body. HTTP 429 is retried only when a complete error envelope identifies a transient rate limit; a numeric status alone is not enough. Known quota or billing rejections (including HTTP 402) are not retried. The default wait is five seconds (`default_delay_seconds`); invalid `Retry-After` or values over `max_delay_seconds` (default 60) stop retries. Send failures and failures after response acceptance are not replayed. Explicit provider error fields may be shown to the requesting client and recorded in failure logs, with control characters replaced and detail bounded to 2048 characters. These fields may contain sensitive provider text. Validated original upstream request IDs are available in private diagnostics. Bench runs disable the IDs at the source with `logging.upstream_request_id: false`, and the collector strips legacy IDs from copied provider logs and omits them from the evidence summary.

Select reasoning replay per model using its configured wire contract. A private
Chat endpoint requiring `reasoning_content` must opt in; do not change replay
fields globally for unrelated providers.

The built-in OpenAI provider uses Responses. In a hand-managed config, omit
`worker.llm.openai.protocol` or set it to `responses`. A custom provider can select
the protocol supported by its endpoint.

Use the [bundled catalog](../../conf/talos.yaml) for model identifiers, prices and supported reasoning efforts. Managed upgrades preserve operator-owned selections. Verify upstream availability before choosing a legacy route. New provider-hosted tools, artifacts and annotations need explicit Talos mappings.

The native Bailian Chat adapter maps the explicit-cache fields documented in
[Bailian Context Cache](https://help.aliyun.com/zh/model-studio/context-cache).
Configure `worker.llm.bailian.base_url` with the workspace and region-specific Base URL
for its API key when using a dedicated host. See the
[Bailian Base URL reference](https://help.aliyun.com/zh/model-studio/base-url).

For the Qwen 3.8 and Qwen 4 models with named effort in the
[Bailian Chat reference](https://help.aliyun.com/zh/model-studio/qwen-api-via-openai-chat-completions),
the adapter sends `reasoning_effort` by default. An explicit `thinking_budget`
selects the budget path. The adapter rejects a request that configures both.
Supported current Qwen Max and Flash models use `max_completion_tokens` for
the runtime output cap unless model parameters select `max_tokens`.

## Plans and durable evidence

Keep design decisions and reusable acceptance procedures with their owning
contract. Keep a task plan in an ignored `IMPLEMENTATION_PLAN.md` file or under
`output/`. Store run results under `output/` and keep these local artifacts out
of Git. Summarize actual checks and remaining limits in the PR.

Split large changes into stages with observable acceptance criteria. Finish
each stage's checks before continuing. Use the
[changed-file checker](../../scripts/check_changed_files.py) for file-size limits.

Before opening the PR, have an independent subagent review the diff in a clean
context (`fork_turns="none"`). Keep one local HTML self-review report per task
under `output/` with concise Chinese findings and evidence links. Review the
rendered HTML at desktop and narrow widths.

## Runtime configuration

Talos uses `${TALOS_HOME:-$HOME/.talos}` as its runtime home. The main files are:

```text
$TALOS_HOME/conf/talos.yaml
$TALOS_HOME/.env
$TALOS_HOME/data/talos.db
$TALOS_HOME/logs/talos.log
```

Keep provider secrets in `.env`; configuration references the corresponding
`TALOS_LLM_*_API_KEY` variables. Repository defaults live under `conf/` and are
copied or upgraded by the runtime rather than edited in a user's home directly.

Managed upgrades align saved keys with the current template before validating
values. Valid configured groups are preserved together, including cross-field
constraints; typed enum variants retain their own fields rather than the
example variant's shape. A unique single-value default may repair an invalid
group; ambiguous or multiple invalid settings require explicit repair without
rewriting the saved file. The complete result validates before backup and write.

`talos.yaml`, `talos-dev.yaml`, and `talos-prod.yaml` share the same configuration
schema. The startup entrypoint selects Server or Worker capabilities. Both Docker
images package `talos-prod.yaml` as `conf/talos.yaml`; deployment examples supply
their listener, TLS and registration settings using that same schema. Keep every
writable field in maintained templates: managed upgrades remove keys absent from
the selected template. Derived paths and private registration state stay outside YAML.

Configuration has six roots shared by every environment and product:

| YAML group | Owner | Responsibilities |
| --- | --- | --- |
| `common` | `CommonConfig` | Host timezone, Cloud client endpoints, account `computer_directory` refresh and outbound personal-product Relay timing. |
| `logging` | Existing `LoggingConfig` | Levels, format, target filters, upstream request-ID privacy and rotation. |
| `storage` | Existing `StorageBackendConfig` | Product database pool, independent `worker_execution` SQLite pool policy and file backends/limits. Database ownership and paths remain separate. |
| `server` | `ServerConfig` | Authenticated ingress, control-plane TLS, embedded Worker selection, managed Docker/Kubernetes deployment, lifecycle timing, node lease and Relay server policy. |
| `worker` | `WorkerConfig` | Default `agent` Harness settings, sibling `agents` definitions, models/credentials, tools/Skills/MCP, workspace, Memory, filesystem, registration and browser bootstrap. |
| `management` | `ManagementConfig` | Local/cloud scheduling, channels, message queue, command idempotency, event replay and shutdown drain. Desktop/TUI assemble these capabilities too. |

`server.managed_workers` describes deployment, not Worker execution settings.
`storage.max_connections` applies only to the product/management database;
`storage.worker_execution` controls the separately owned execution SQLite pool.
Neither namespace changes Session ownership or shares a database between machines.
`worker.agents` definitions reuse `worker.agent.kernel`'s typed field schema;
per-Agent Kernel overrides use their own defaults and may set `timezone`.
Only the root Kernel timezone derives from `common.timezone`.
`logging.file` and `storage.connection_string` are derived and not writable.
Sync is retired and is not part of the startup tree.

All three main profiles, the benchmark profile and deployment templates expose
active writable defaults. Disabled TLS/registration/deployment blocks remain
null with commented required inputs. Secrets use existing environment placeholders
and protected files. CLI/packaging inputs and protocol/security invariants are not
invented as business YAML fields. Configuration APIs retain semantic LLM/WebSearch
paths; transport DTOs carry complete Provider HTTP timeout/retry/TLS values.

Provider HTTP retries preserve the accepted-response/transport-failure rules;
only eligible rejections are replayed. Per-Provider `http_retry` controls attempt
and delay limits through the existing HTTP owner. Relay client/server timing
stays with the corresponding existing transport owner; it never changes frame,
authorization or registration protocols. The node lease must exceed the Runner's
fixed 30-second renewal cadence. Reflection text stays within 1..=4000 characters.

Lifecycle, storage and Relay policy apply at process construction. Model/search
API edits use the existing atomic Worker reload path; no second config manager is
introduced. Startup `TALOS_LLM_PROVIDER`, `TALOS_LLM_MODEL`, `TALOS_LLM_BASE_URL`
and `TALOS_LLM_REASONING_EFFORT` override YAML after placeholder resolution;
`TALOS_LOG_FORMAT` overrides the logging format. Process environment overrides
`.env`; `.env` preserves the existing secret/placeholder storage policy.

Whole-file validation checks schema and pure cross-field consistency. Only enabled
capabilities open external credentials, executables, listeners or cloud resources.
Every composition uses the existing Config/ConfigStore and Services; no parallel
configuration manager, SDK or service is introduced. Root/explicit Agent Kernel
policies reuse one validator. Server timing is checked even without managed Workers.

Existing configuration API operations retain their semantic typed payloads:
`llm` and `webSearch` address the selected Worker's `worker.llm` and
`worker.agent.kernel.tools.web_search`; `sessionMessageSendPolicy` belongs to
`management.message_queue.default_send_policy` and remains management-owned. Managed
runtime administration patches `server.managed_workers` and `server.runtime`.
Writes preserve unrelated owners and keep secrets in the existing env store.
Normal readers/writers accept only the owned schema; there are no flat-field aliases.

Before strict loading, the existing managed upgrader takes the same configuration
file lock as settings writes, then relocates flat legacy fields
into their owners, then aligns template shape, performs the existing safe repairs
and materializes absent typed defaults inside lists/maps/active optional groups.
Consistent mixed old/new mappings merge; different leaves, explicit nulls or lists
fail rather than guessing precedence. Full validation precedes exact-original
backup and atomic write. A second upgrade is a no-op. Startup logging reuses the
same in-memory relocation before upgrade; it does not implement another reader.
The unused legacy `cloud.auth.introspection_cache_ttl_seconds` setting is retired:
it never controlled the existing authorization protocol and is not repurposed as
a new security policy. Explicit `TALOS_CONFIG` files remain operator-managed and
must be converted to the owned tree by their operator rather than silently rewritten.

## End-to-end tests

```bash
just e2e-group 01_models
just e2e-group 09_app_server
```

Use the smallest scenario that proves the changed behavior. See
[`talos-e2e/README.md`](../../talos-e2e/README.md) for scenario ownership and
environment requirements.

## Generated artifacts

Regenerate App Server schema and TypeScript protocol output after changing the
current protocol shape:

```bash
just gen-app-protocol
```

Generated files are changed only by their owning generator and are committed
with the source definition. Configuration type changes require the configuration
schema generator; experimental API changes include their experimental schemas.
Dependency changes update and commit `talos-rs/Cargo.lock` and applicable Bazel,
Buck, Nix, or other lockfiles. CI uses the committed Cargo graph with `--locked`;
update dependencies explicitly during development, never by regenerating the graph
in CI. Version preparation updates local workspace lock versions as described in
[Release workflow](RELEASE.md). New compile-time resources (`include_str!`, `include_bytes!`, migrations,
schemas, fixtures) require corresponding build declarations.

## Build storage

```bash
just target-size
just clean-incremental
```

Use `just clean-debug` only when a clean debug rebuild is necessary. Removing
the whole target directory is not a routine verification step. Wait for Rust
build locks and caches; do not kill build commands by PID.

See [Release workflow](RELEASE.md) for versioned product releases.
