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

Rust product builds consume the public `talos-cloud-sdk = "=0.1.3"` and
`talos-sync-sdk` registry packages; no adjacent Cloud source checkout is used.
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

The shared ESLint configuration applies `recommendedTypeChecked` across Web,
Desktop and SDK sources, including unsafe value propagation, Promise handling
and redundant types. Decode untrusted JSON as `unknown` and validate it at the
owning boundary. Test doubles must follow the real interface; Vitest's method
assertions use its framework-aware `unbound-method` rule. Its asymmetric matchers
return `any`, so nested expected values explicitly use `unknown`.

Web enforces Rules of Hooks, Effect dependencies, complete TanStack Query keys,
stable Query clients/dependencies, and core image/ARIA checks. Include resource
identity in cache keys; retain the intended connection lifetime when fixing
Effect dependencies. Synchronize current event callbacks and ownership refs during the commit phase
when their identity must not restart a stream. Rendered focus and modal lifecycle still require
behavioral/browser acceptance. Test rules reject focused tests and unchecked
asynchronous Testing Library calls.

Handle asynchronous work with `await`, a returned Promise or an error-handling
boundary. `void` documents intentionally detached work; it does not catch
rejections. Router-owned navigation may discard its completion Promise because
the data router owns navigation and route errors. Resource-menu actions and
authentication polling retain their local error handlers. Synchronous `act`
callbacks return void; Promise-returning callbacks preserve asynchronous flushes.

`pnpm --dir talos-app check:repo` also runs `check:architecture` and `check:unused`.
Dependency-cruiser resolves aliases and relative imports before applying layer
boundaries: shared capabilities and widgets cannot import features, and app/pages
use feature barrels. All shared directories are protected, including new ones,
with explicit exceptions for store composition and test helpers. The persisted app store remains the composition point for
feature-owned Zustand slices. Knip checks unused files, exports and dependencies
across all pnpm workspaces. Public SDK package exports and actual external script
or HTML entrypoints remain explicit; do not mark all source files as entries.

Rust PR/main quality tasks, pre-push and release source checks run scoped
`just clippy --locked --all-targets` and workspace-wide `just deps-check`.
Clippy type-checks test/example targets and workspace default Clippy lints are
errors, together with `dbg!` and `todo!`. Fix diagnostics in their owning source
or generator. Do not enable all features or restriction lints without checking
supported combinations. `just deps-check` also validates isolated normal/build product dependency graphs; personal entries must exclude Server authority, managed runtime and Server Relay. The runtime quality gate checks the standalone Worker binary separately without test targets, so product dev-dependency feature unification cannot conceal missing node capabilities. Build distributable products in separate Cargo invocations because workspace feature unification can include Server code in otherwise personal artifacts. The Base CI gate checks personal and Server feature combinations and runs both actual test suites without a default-feature test archive.

Cargo-machete rejects unused manifest dependencies;
generated protobuf/gRPC runtime dependencies have explicit package metadata.
`just install-tools` installs the pinned dependency checker, and CI installs it
with Clippy and the pinned Rust toolchain.

New custom rules need accepted/rejected fixtures. Preserve existing error,
layering and metadata checks instead of introducing a second policy owner.

## Validation by delivery stage

```text
Local iteration --> pre-commit --> pre-push --> PR / main CI --> source Release
 scoped behavior    staged files  changed areas  path filters    public gates
 + quality gates    + fast checks + quality      + quality       before publication
```

| Stage | Current responsibility |
| --- | --- |
| Local | Scoped `just test -p <package>` and frontend scenarios, plus applicable quality gates |
| pre-commit | Changed-file policy, selected frontend ESLint, shell syntax, Rust formatting |
| pre-push | Product changes trigger frontend or Rust checks; tags validate metadata and require publisher/CI candidate provenance |
| PR/main CI | Shared content-aware scopes include build/workflow inputs; version-only changes run metadata/policy checks |
| Release | Public workflow runs source checks before builds and native installation before publication |

See [hook scripts](../../scripts/run-pre-push-checks.sh) and
[Rust workflow](../../.github/workflows/talos-rust.yml) for exact commands.
Shared Rust/Node/pnpm versions come from `.github/release-toolchain.env`.
[`pr-e2e.yml`](../../.github/workflows/pr-e2e.yml) coordinates PR/main CI; named
reusable workflows expose WebUI, Desktop, TUI, Server modules and lightweight
installer contracts. `talos-webui.yml` and `talos-desktop.yml` share `ci-category.yml`
while receiving distinct module plans. The existing five required context names remain fixed
aggregate gates. Documentation and metadata changes skip heavy jobs while the
policy and aggregate checks still report results.
Draft PR pushes run the same checks; marking an unchanged head ready does not
repeat business CI.
WebUI and Desktop preview scenarios use the same [Office package lock](../../.github/scripts/preview-office.lock).
The preview preparation job warms the runner cache from the signed Ubuntu 24.04
snapshot. Each preview job installs the locked packages on its own runner, using
the cached archives when available. Update the snapshot date and package versions
together when refreshing this lock.

Module and aggregate job conditions use `!cancelled()` so failures still reach
their gates while a new PR push can cancel obsolete work immediately. Cleanup
and evidence-upload steps may still use `always()`.
See [GitHub's cancellation behavior](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-cancellation).

The selector resolves Cargo and pnpm workspace ownership and reverse dependencies.
Each changed owner contributes checks; mixed changes take their union, including
both sides of renames and deleted paths. Server selects affected Rust packages
under client, SDK, skills, MCP, tools, actions, runtime and binary ownership.
Leaf action/SDK edits select representative owning scenarios; common runtime and
wire changes expand across consumers. Generated wire owners also select frontend
consumers. Unknown executable/build inputs remain conservative. Runtime Markdown
resources are product inputs; documentation ownership is not inferred solely
from a Markdown suffix.

| Owner | Hosted checks |
| --- | --- |
| WebUI, including build configuration | Web package checks, Computer deletion and resource tabs; native Desktop resource acceptance for the shared renderer |
| Desktop | Desktop package checks and native resource/browser/MCP cases; media, preload, IPC, controller and packaging inputs also select Docker Worker media |
| TUI presentation | `just check/test -p talos-tui` and secretless `08_tui/controlled_chat`; no Server/Browser/installation suites |
| Server/shared runtime | Affected packages and public model, app-server, file, sandbox and output-log acceptance; dependent clients expand as required |
| Installation scripts, packaging contracts and release-install tooling | Lightweight shell/archive contracts; heavy native/container installation and architecture matrices run in release or manual preflight |
| E2E scenarios/helpers | Owning scenarios and harness regressions; shared runner/fixtures retain broad representative coverage |

PR gates retain Docker Worker browser/files/control/authentication journeys and
OS-specific MCP/sandbox business acceptance when their owners change. Release
packaging checks do not substitute for these scenarios. Heavy installation runs
only before publication or through `release-preflight.yml`; container acceptance
consumes the same run's TUI product, without a Rust toolchain or build volume.

All selected Linux E2E binary requirements are compiled together through
`just build --locked`. An independent shared producer builds the selected Rust test
archives through `just test-archive`, preserving each owner's package and feature
selection while reusing one Cargo target directory. Server, TUI and Rust E2E
consumers execute their own archive through `just test`; the native and Docker
sandbox journeys execute the same Linux sandbox tests in both environments.
The product and test producers run in parallel; frontend scenarios do not wait
for Rust test compilation. Native macOS checks retain native build and execution.

Each executable has its own checksum-verified, executable-preserving archive.
Consumers download only their declared current-run binaries and test archive.
Artifact names remain stable across failed-job retries; only the build producer
may overwrite them on a full retry. Missing or corrupt supplied artifacts fail
rather than starting a replacement build. Debug products and test harnesses are
separate build outputs; release installation retains release-build verification.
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

Dependency caches never count as test evidence. A separate exact-input success
record may reuse a completed task within the same PR, runner image, architecture
and UTC day. Its fingerprint includes task commands/selection, relevant merged-tree
sources and transitive dependencies, manifests/locks, fixtures/resources,
configuration and CI definitions. Repository-wide formatting/error/repository
checks include their wider input sets. Build reuse also verifies the archive
checksum. There are no prefix success restores: missing, invalid, failed or
cancelled evidence reruns the task. Reuse additionally requires the originating
workflow run's latest attempt to be completed and successful; API/access failures
rerun checks. Manual dispatches and explicit rerun attempts always rerun tests.
Current-head gates still require every
selected job to succeed. Reused jobs report the prior run/SHA in the job summary.
Changes to relevant base-tree inputs, compiler flags or workflow definitions
invalidate reuse; comparing only the newest push is never sufficient.

Check records use a fresh immutable storage slot for each run and attempt. A
read-only, same-ref cache lookup resolves a complete key under the full input
hash before exact restoration and origin validation. A later success can therefore
replace rejected failed-origin evidence without modifying an old cache entry.
Build archives retain one checksum-verified blob per input key. Source fingerprints
track file kind and Git's executable bit, rather than runner-specific read/write
permissions.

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

## Model connection acceptance

The native OpenAI adapter retries HTTP 502, 503 and 504 gateway rejections
before returning a response, with at most five retries and a fixed five-second
wait after each retryable rejection. Each resend has its own HTTP timeout. The adapter preserves the
serialized request and final typed error. HTTP rejection warnings record the
protocol, status, attempt, elapsed time, retry decision and any validated
upstream request ID. Transport warnings record the failure category.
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
`worker.llm.openai.protocol` or set it to `responses`. A custom provider can select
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

For complex or staged work, maintain a task-owned `IMPLEMENTATION_PLAN.md`
(ignored by Git) with stages, success criteria, checks, and factual status.
Reuse the current task's plan; when the root plan belongs to another task, keep
this plan alongside the current task's spec. Simple edits need no new plan.
Specs describe architecture, objects, APIs, state schemas, errors, and safety
constraints. Tracked documentation may include reusable verification procedures
and acceptance checklists, but actual self-test/acceptance records, result tables,
logs and screenshots belong only in ignored root `output/`, not verification-only
spec or deployment Markdown. Keep implementation decisions in their owning
contracts and summarize actual verification, limitations and blockers in PR
evidence before retiring a local plan. Historical verification is not a new result.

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

Configuration has one owned tree, shared by every environment and product:

| YAML group | Typed owner | Responsibilities |
| --- | --- | --- |
| `common` | `CommonConfig` | Timezone, logging, cloud client endpoints and personal-product directory freshness/request policy. |
| `management` | `ManagementConfig` | Local/cloud management: Automation maintenance, channels, message queue, command idempotency, replay, shutdown drain and product metadata/attachment storage. Desktop/TUI compose this owner too. |
| `server` | `ServerConfig` | Authenticated gateway, control-plane TLS, embedded Worker selection, managed Docker/Kubernetes deployment, lifecycle timing and registration lease. |
| `worker` | `WorkerConfig` | Agent/Harness, model catalog and credentials, tools/sandbox/Skills/MCP, workspaces, Memory, filesystem UI, registration connection and browser bootstrap. |
| `sync` | Existing `SyncConfig` | Optional personal-device synchronization, independent of registration, routing and execution. |

`server.managed_workers` configures how the Server creates and controls Workers;
it is not a Worker execution setting. Product metadata and attachments use
`management.storage` because both local personal products and cloud management own
these capabilities. The Worker execution database, registration credentials and
runtime identities remain private/derived; no second YAML persistence model is added.

All profiles expose active serialized defaults. Inactive control-plane TLS,
registration and managed deployment groups stay `null`, with commented field
examples and required deployment inputs. An explicit Agent `provider.kernel` uses
its own typed defaults, including writable `timezone: UTC`; only
`worker.agent.kernel.timezone` derives from `common.timezone`. Derived
`common.logging.file` and `management.storage.connection_string` are not writable.
Internal protocol/security invariants, protected state and retry implementation
details do not become arbitrary settings. Tunable reflection, registration lease,
shutdown, directory and browser-bootstrap policies use their owning config.
The registration lease must exceed the Runner's fixed 30-second credential
renewal cadence. Reflection text may be reduced within 1..=4000 characters;
it cannot widen the existing auxiliary-context safety bound. Lifecycle deadlines
use bounded integer seconds and directory concurrency uses a bounded integer count.
These lifecycle policies apply on process construction; Worker model/search edits
continue through the existing live reload path.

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
