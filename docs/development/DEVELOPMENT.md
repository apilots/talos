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

Rust product builds consume the public `talos-cloud-sdk = "=0.1.3"` registry package.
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
```

Run `just fmt` after Rust edits. Broad Rust changes require `just fix -p <package>`
before committing, after reviewing the affected package. Shared or high-impact
changes may require broader checks after scoped validation. Use `just test`
through cargo-nextest rather than substituting bare `cargo test`.

Frontend validation is run from `talos-app`:

```bash
pnpm --dir talos-app lint
pnpm --dir talos-app test
pnpm --dir talos-app typecheck
pnpm --dir talos-app build
pnpm --dir talos-app check:repo
```

Use `pnpm --dir talos-app --filter <package> <script>` for a scoped frontend
check, for example `pnpm --dir talos-app --filter @talos/sdk-core typecheck`.

The frontend CI gate runs typecheck, lint and repository checks before tests and
bundling. Standalone Web and Desktop `build` commands retain type checking.
`build:bundle` (Web) and `build:checked` (Desktop/root) are packaging steps for
callers that have already passed the workspace typecheck. They preserve the Web
and Desktop base-URL variants without rerunning tsc for each bundle. SDK exports
point to TypeScript sources and their no-emit build scripts duplicate typecheck;
CI completes that check before the consuming application bundles.

### Static analysis policy

[ESLint](../../talos-app/eslint.config.mjs) owns frontend diagnostics. Preserve the intended connection lifetime when fixing Effect dependencies. Rendered focus and modal lifecycle require behavioral coverage.

Handle asynchronous work with `await`, a returned Promise or an error-handling
boundary. `void` documents intentionally detached work; it does not catch
rejections. Router-owned navigation may discard its completion Promise because
the data router owns navigation and route errors. Resource-menu actions and
authentication polling retain their local error handlers. Synchronous `act`
callbacks return void; Promise-returning callbacks preserve asynchronous flushes.

Keep the persisted app store as the composition point for feature-owned Zustand slices. Declare real external entry points for unused-export analysis.

Build distributable Rust products in separate Cargo invocations. Workspace feature unification can otherwise include Server code in personal artifacts. Review supported combinations before enabling additional features or restriction lints.

New custom rules need accepted/rejected fixtures. Preserve existing error,
layering and metadata checks instead of introducing a second policy owner.

## Validation by delivery stage

The [pre-push hook](../../scripts/run-pre-push-checks.sh), [change selector](../../.github/scripts/ci_impact.py) and [CI plan](../../.github/scripts/ci_plan.py) define which checks run.

WebUI and Desktop preview scenarios use the same [Office package lock](../../.github/scripts/preview-office.lock).
The preview preparation job warms the runner cache from the signed Ubuntu 24.04
snapshot. Each preview job installs the locked packages on its own runner, using
the cached archives when available. Update the snapshot date and package versions
together when refreshing this lock.

Integration tests read `CARGO_BIN_EXE_<name>` at runtime so Nextest can remap
executables extracted from an archive; compile-time `env!` embeds the producer's
target directory. See [Nextest build reuse](https://nexte.st/docs/ci-features/archiving/).

The sandbox environment is published as `ghcr.io/apilots/talos-sandbox-base` by
`sandbox-base.yml` on owning main changes or maintainer dispatch, never by PR
code. `.github/sandbox-base.env` records a readable environment version and its
immutable digest, for example `talos-sandbox-base:v0.1.0@sha256:…`, for anonymous
PR pulls. Environment versions are independent of product releases;
`.github/ci-toolchain.env` pins matching host/container tools. To update the
environment, dispatch the reviewed Dockerfile and version/checksum inputs with
a new `vMAJOR.MINOR.PATCH` workflow input, verify public pull and sandbox
acceptance, then update the version and digest together in a PR. Existing
versions cannot be overwritten; automatic main runs verify the locked version
instead of rebuilding it. The one-platform environment
publish is separate from product release installation and architecture validation.
The local Dockerfile remains usable for standalone acceptance without supplied
archives. CI Docker sandbox execution reuses the test archive and launcher,
without creating a fresh target volume or compiling project/tool sources.
The runtime image includes the checksum-verified Cargo executable matching the
release Rust version for sandboxed development-tool acceptance, without rustc
or a source-build toolchain.

Manually rerun maintainer/provider-backed E2E or release validation when their
external/topology/packaging contracts apply; daily exact-input records do not
replace those gates. See the selector and workflow regressions with
`python3 -m unittest discover -s .github/scripts -p '*_test.py'` (Python 3.11+).

CI success does not substitute for unrun scoped tests, snapshots or real-path
acceptance. Error changes require source/disclosure, transport/replay coverage
and generation per [Error contract](../architecture/ERROR_MODEL.md).
For documentation-only changes, verify links, examples, ASCII layout and source
claims; do not claim runtime behavior was tested by a Markdown check.

## Behavioral verification

- Verify observable behavior across affected parsing, service, transport, SDK, UI/TUI, and runtime boundaries. Add regression coverage for executable bug fixes. Talos reasoning, tool calls, context injection, session state, or runtime policy changes require integration tests.
- Unit and local integration tests are deterministic: no real external services, external network, unstable timing, or implicit process-global environment. Controlled local test servers are allowed for transport checks; pass flags, config, or dependencies instead of mutating process environment.
- Real integration E2E may use external services, networks, and models. Record prerequisites and unmet conditions; simulated tests do not replace real acceptance.
- Manual validation exercises the complete affected user path with all required services, including frontend and backend when both are needed. Screenshots or logs demonstrate behavior, not just a static page opening.
- Reuse test helpers and fixtures. Avoid tests of static definitions or negative tests for removed logic. Rust-specific assertions and layout are defined in [Test organization](RUST.md#test-organization).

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

The native OpenAI adapter retries HTTP 502, 503 and 504 gateway rejections
before returning a response, with at most five retries and a fixed five-second
wait after each retryable rejection. Each resend has its own HTTP timeout. The adapter preserves the
serialized request and final typed error. HTTP rejection warnings record the
protocol, status, attempt, elapsed time, retry decision and any validated
upstream request ID. Transport warnings record the failure category.
Explicit-protocol custom providers also emit HTTP rejection/transport warnings,
including provider/model identity, protocol, stream mode, status when present,
elapsed time and a validated upstream request ID. These diagnostics do not add
retries. Bench retains both native OpenAI and explicit-protocol records using
the lowercase protocol identifiers emitted by the adapters.

Accepted responses, transport failures, rate-limit rejections and interrupted
streams retain their existing behavior; emitted model/tool blocks are never
replayed by this policy.

Native and custom model connections share HTTP defaults: 10 seconds to connect,
120 seconds for a non-streaming response, 90 seconds of streaming read inactivity,
and 900 seconds total for a stream. Explicit `http_timeouts` overrides take
precedence. Maintained configuration templates include nullable policy fields so
managed upgrades preserve saved native-provider overrides across restarts.

Select reasoning replay per model using its configured wire contract. A private
Chat endpoint requiring `reasoning_content` must opt in; do not change replay
fields globally for unrelated providers.

The built-in OpenAI provider uses Responses. In a hand-managed config, omit
`llm.openai.protocol` or set it to `responses`. A custom provider can select
the protocol supported by its endpoint.

The default OpenAI catalog includes GPT-6.2 Astra/Sol, GPT-6.1 Sol/Terra,
and GPT-6 Astra/Sol/Luna. The profiles use standard short-context rates and 30-minute
cache-write rates.

Reasoning effort includes an explicit `max` value. A model must list it in
`reasoning_efforts` before clients can select it; unspecified lists preserve the
previous four levels. Current OpenAI GPT-6 models and DeepSeek Flash/Pro expose
`max`. Claude adaptive models send the selected level in `output_config.effort`,
keeping `xhigh` and `max` distinct. Explicit `thinking: {type: adaptive}`
remains in force when the selection is None/Off; those profiles use the provider
default effort rather than disabling thinking. Qwen4 exposes `light`, `high`, and `xhigh`;
its documented `max` compatibility alias is not advertised as another level.
Ollama Qwen3.8 uses provider-default thinking until local model metadata confirms
its accepted effort names. Bundled DeepSeek catalogs list `deepseek-flash`
(V4.1 Flash) and `deepseek-v4-pro` (V4 Pro), with Flash selected for both the
main and inner model. Managed upgrades preserve operator-owned saved catalogs
and selections, including the legacy Flash aliases still accepted upstream;
they do not forcibly migrate or prune those entries. OpenRouter free routes
may change availability independently of the bundled catalog; check the provider
model list before selecting a legacy route.

When reasoning is off, the official OpenAI connection sends `none` for
`gpt-6-luna` and `gpt-6.1-terra`. GPT-6.2 Astra and Sol require reasoning.
Talos omits the effort for these models when reasoning is set to off, so OpenAI
uses the model's default. See the [OpenAI GPT-6.2 guide](https://developers.openai.com/api/docs/guides/latest-model).

The built-in OpenAI connection sends
`store: false` and requests encrypted reasoning for manual history replay.
It requests `reasoning.summary: auto` when it sends an enabled reasoning effort.
Responses function tools set `strict: false` so optional tool arguments keep
their declared semantics. Responses JSON and SSE retain refusal text, report
text-only output limits as `length`, and propagate failed responses as errors.
Official Responses requires a terminal event and checks finalized tool arguments.

Native OpenAI, OpenRouter, and custom Responses connections share output decoding.
Output indices and item IDs match deltas with completed parts, items, and the
terminal snapshot. An explicit assistant phase resolves the same Agent text
block, including when it arrives after that block's text is complete.
Function calls need a name before dispatch, and encrypted reasoning stays in the
continuation. Provider-hosted tools, artifacts, and annotations require dedicated
Talos mappings.

Responses maps reported cache reads and writes to per-call and turn metrics.
The Agent records reported `reasoning_tokens` as a breakdown already included in
the provider's output and total token counts.

The native Bailian Chat adapter maps the explicit-cache fields documented in
[Bailian Context Cache](https://help.aliyun.com/zh/model-studio/context-cache).
Configure `llm.bailian.base_url` with the workspace and region-specific Base URL
for its API key when using a dedicated host. See the
[Bailian Base URL reference](https://help.aliyun.com/zh/model-studio/base-url).

For the Qwen 3.8 and Qwen 4 models with named effort in the
[Bailian Chat reference](https://help.aliyun.com/zh/model-studio/qwen-api-via-openai-chat-completions),
the adapter sends `reasoning_effort` by default. An explicit `thinking_budget`
selects the budget path. The adapter rejects a request that configures both.
Supported current Qwen Max and Flash models use `max_completion_tokens` for
the runtime output cap unless model parameters select `max_tokens`.

## Plans and durable evidence

Keep design decisions and reusable acceptance procedures in their owning contracts. Record the commands and outcomes of a particular run in local evidence, then summarize them in the PR. A task plan belongs to one task. Start a separate plan when another task owns the existing file.

At stage boundaries, check scope, non-goals, reusable infrastructure, and the
smallest viable change. Complete that stage's checks and cleanup before starting
the next authorized stage. Partial implementation or compilation alone is not
stage completion; a completed stage does not require an extra approval unless
the task or an applicable contract explicitly requires it.

Keep non-mechanical changes within approximately 800 changed lines and complex
logic changes within 500; split larger work into reviewable stages and identify
the first deployable slice. Split modules by responsibility, including pages,
dialogs, lists, search, forms, runtime panels, and TUI panels. Target Rust modules
below 500 lines excluding tests; do not add responsibilities to files above
approximately 800 lines without a recorded reason. Keep orchestration files
focused and move related tests, docs, and invariants with extracted code.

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
