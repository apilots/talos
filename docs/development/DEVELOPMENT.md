# Development workflow

[中文速查](DEVELOPMENT_zh.md) · [Worktree and collaboration rules](../../AGENTS.md) · [Release workflow](RELEASE.md)

Run commands from the task worktree root with a separate `TALOS_HOME`.
The [justfile](../../justfile) runs Rust commands in `talos-rs`.

## Setup

Put Python 3.11+ and `protoc` on `PATH` for Git hooks and Rust builds.
Install `protoc` with `brew install protobuf` on macOS or
`sudo apt-get install protobuf-compiler` on Debian/Ubuntu.

```bash
just install-tools
just setup-git-hooks
pnpm --dir talos-app install
```

## Scoped validation

Substitute the affected Rust crate or frontend package in these examples.

```bash
just fmt-check
just check -p talos-service
just test -p talos-service
just clippy -p talos-service
pnpm --dir talos-app --filter @talos/sdk-core typecheck
pnpm --dir talos-app check:repo
```

`just test` uses Nextest. Review the scope before running `just fix -p <package>`.
Build distributable Rust products separately to prevent Cargo from enabling
Server features in personal builds. Standalone frontend builds include type
checking. [CI](../../talos-app/package.json) checks types before packaging.

### Static analysis policy

- Review React effects against connection lifetimes. Test focus and modal behavior.
- Assign an error handler to detached promises. Keep Zustand slices in their
  features and compose them in the app store.
- Add passing and failing fixtures for new [lint](../../talos-app/eslint.config.mjs)
  and [repository checks](../../talos-app/package.json).

## Behavioral verification

- Add regression tests for fixes. Use integration tests for Agent reasoning,
  tools, context injection, Session state and runtime policy.
- Keep tests deterministic with explicit dependencies, controlled local servers
  and [shared fixtures](RUST.md#test-organization).
- For manual acceptance, run the required services and record observable results.
  For documentation, check links, examples, diagrams and claims against their sources.

## End-to-end tests

Run the smallest [E2E scenario](../../talos-e2e/README.md) that exercises the
change. Record missing prerequisites and skipped checks.

```bash
just e2e-case 01_models/health_and_models
just e2e-group 09_app_server
```

Rust builds use the [pinned Cloud SDK](../../talos-rs/Cargo.toml). For isolated
Cloud auth tests, set `TALOS_CLOUD_SERVER_BIN` or put `cloud-server` on `PATH`.
Read `CARGO_BIN_EXE_<name>` at runtime so Nextest can remap archived binaries.

## Generated artifacts

- After changing the App Server protocol, run `just gen-app-protocol`. Commit
  [schemas and TypeScript](../../talos-rs/crates/gateway/app-protocol/README.md#generated-artifacts)
  with their definitions. Regenerate affected configuration and experimental
  schemas with their owning generators.
- Commit dependency changes with the affected lockfile, [Cargo.lock](../../talos-rs/Cargo.lock)
  or [pnpm-lock.yaml](../../talos-app/pnpm-lock.yaml). CI uses Cargo `--locked`.
- Declare new compile-time resources in the relevant builds, including embedded
  files, migrations, schemas and fixtures.

## Commit subjects

Follow the [commit conventions](RELEASE.md#commit-subjects) for non-merge
commits. Run `just test-commit-messages` when changing those rules.

## Plans and durable evidence

Keep design decisions and reusable acceptance steps with their owning contract.
Keep local plans in the ignored `IMPLEMENTATION_PLAN.md` or `output/` and test
results in `output/`. Summarize checks and limitations in the PR.

Split large changes into verifiable stages. Finish each stage's checks before
continuing and observe the [file-size limits](../../scripts/check_changed_files.py).

Before opening the PR, test the changed behavior, review the diff and have
an independent subagent review it in a clean context (`fork_turns="none"`).
For UI changes, show screenshots from the running product inline in chat for
the affected scenarios, screen sizes and themes. Do not generate HTML reports.

## Validation by delivery stage

The [pre-push hook](../../scripts/run-pre-push-checks.sh), [CI selector](../../.github/scripts/ci_impact.py)
and [CI plan](../../.github/scripts/ci_plan.py) select checks. Public PR checks
use no secrets. See [contribution policy](../../CONTRIBUTING.md#ci-and-external-contributions)
for maintainer-only checks on `main`.

- For [runtime image](../../.github/workflows/runtime-base.yml) changes, pin the
  new digest in the affected Dockerfiles or [Preview lock](../../.github/preview-apt-base.env)
  and run both Preview scenarios against the new pins.
- Verify the [sandbox image](../../.github/workflows/sandbox-base.yml) and
  scenarios before updating the [locked version and digest](../../.github/sandbox-base.env) together.

## Error handling

Preserve typed causes and add context at ownership boundaries. Use
[TalosResult](../../talos-rs/crates/infra/error/src/lib.rs) in Rust, `ErrorCode`
and typed parameters for decisions, and `InternalError` for unclassified failures.
The operation or Turn decides retryability. Keep tool outcomes in `ToolDispatchFailure`
and retain the in-process result alongside the published terminal fact.

### Public projection and presentation

Project failures through [ApiError](../../talos-rs/crates/infra/error/src/api_error.rs)
with a reviewed English reason. User-requested resource names may appear.
Keep credentials, server paths, SQL, raw response bodies and diagnostics private.
See [provider diagnostics](../../talos-rs/crates/common/llm/README.md#diagnostics)
for the exception covering explicit provider error fields.

- Use `ApiResponse` for application failures and numeric codes for
  JSON-RPC framing errors. Preserve HTTP status, `Allow` and `Retry-After` when
  replacing representation headers. After SSE headers, send an event or end the stream.
- Preserve source-owned error codes through adapters and replay. Failed Turns
  carry `ApiError` and Turn-owned retryability. Publish notices on the [durable Timeline](../architecture/RUNTIME_ARCHITECTURE.md#product-notices-share-the-durable-timeline).
- Decode untrusted errors once at ingress and keep parser causes
  private. Electron passes plain IPC envelopes to the [renderer SDK](../architecture/CLIENT_ARCHITECTURE.md#client-ownership)
  for typed reconstruction. Keep UI state and history structured. Render typed
  descriptors with backend English as fallback. Show failed Turns even without
  assistant text. CLI and TUI display `to_api_error().message`.

### Reporting ownership

Call `talos_logging::report_error` once at the handling boundary. Log business
failures at WARN and internal failures at ERROR. Keep causes, context and stacks
private. Report cleanup or persistence failures separately if they would otherwise be lost.
Document where responsibility transfers before discarding a `Result`.

| Failure | Report owner |
| --- | --- |
| HTTP/RPC request or request-owned compaction | Request adapter |
| Background Turn or recovery | Service completion |
| Failure converted into a tool result | Agent kernel |
| Bash capture failure retained with command output | Bash runtime finalization |
| MCP startup failure retained in status | MCP runtime |
| Process, automation or output-log maintenance | Owning process or task |

### Error verification

Check the cause, public message and single report owner across affected
requests, streams and history. Change one field at a time in a valid fixture
to test rejection. Test translated descriptors in both languages.
Use the [error contract check](../../scripts/check_error_contract.py),
[Web/Desktop scenario](../../talos-app/scripts/error-contract-e2e.py) and
[generated artifacts](#generated-artifacts) as applicable. Check [upgrade requirements](../../deploy/README.md#data-upgrades)
for protocol and migration changes.

## Runtime configuration

`TALOS_HOME` defaults to `~/.talos`. It contains `conf/talos.yaml`, `.env`,
`data/talos.db` and `logs/talos.log`. Keep secrets in `.env` and reference
them by name. Edit [repository templates](../../conf) for defaults.

Development, production and default templates share one schema. Both Docker
images package `talos-prod.yaml` as `conf/talos.yaml`. The entrypoint selects
Server or Worker capabilities. Keep derived paths and private registration
state outside YAML.

[Managed configuration](../../deploy/README.md#computer-identity-transport-and-configuration-access)
upgrades drop keys absent from the template, so include every writable field.
Preserve valid groups, cross-field constraints and typed variants. Repair an
invalid group automatically only when a single default resolves it unambiguously.
Otherwise require explicit repair and leave the file untouched. Validate the
full result before backup and write. Explicit `TALOS_CONFIG` files skip normalization.

## Model connection acceptance

Check [provider behavior](../../talos-rs/crates/common/llm/README.md) for TLS,
retries, diagnostics and model-specific wire formats. Use the [bundled catalog](../../conf/talos.yaml)
for model IDs, prices and reasoning options.

## Interrupted CLI evidence

Use [`talos exec --events`](../../talos-rs/apps/tui/README.md#interrupted-runs)
to retain completed events if a run ends before trajectory export.

## Build storage

Check `just target-size` first. Use `just clean-incremental` to reclaim space
or `just clean-debug` for a full debug rebuild. Avoid routine deletion of
`target/`. Wait for build locks and caches to clear without killing build processes.
