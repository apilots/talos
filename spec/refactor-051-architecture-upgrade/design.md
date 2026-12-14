# Refactor 051 · Architecture upgrade

**In review** · [PR #271](https://github.com/apilots/talos/pull/271)

## Decision

Keep the current execution flow. Move each decision to the layer that owns
its state, then remove the redundant implementation from its callers.

```text
Web / Desktop / TUI → SDK → Gateway → Service → Coordinator
    → Worker Agent API (Library or RPC)
    → AgentRouter.harness(agentId) → AgentHarness.start(params)
    → AgentProvider.session(context) → AgentSession.turn(params)
    → Kernel → model and tool calls

Worker journal → product Store projection → Timeline → SDK → clients
```

The Coordinator resolves the authorized Session binding. The Worker router
selects a live Harness by Agent ID. The Harness admits execution and owns
its journal. The Provider owns Session handles and the Kernel loop.

The product service owns authorization, orchestration, projections and
follow-up work. It runs locally for personal Desktop and TUI installations
and on Server for managed Workers. Relay forwards remote requests to the
owning computer. Local work can continue without Server or Sync. Subagents enter
the same flow through a child Session. Channel adapters enter through the
product service.

Only composition roots assemble concrete implementations. Both local and
Server product services use Worker API handles through Library or RPC. Worker code
receives scoped resource ports for callbacks. Common contracts depend on
neither composition root. Keep the crate graph acyclic.

## Relationship to earlier work

This design starts at [8d2222ed8](https://github.com/apilots/talos/commit/8d2222ed89a1796f92d2482113123444ec3ceb20)
with main `92e4895f3` integrated. It covers the remaining architectural
decisions in the same PR. The observations below come from code review.
Reproduce the suspected failure paths before changing behavior.

- Keep [046 ownership](../refactor-046-worker-session-execution/design.md),
  [047 listener-free calls](../refactor-047-embedded-worker-library/design.md),
  [048 storage and fork semantics](../refactor-048-incremental-session-history/design.md)
  and [049 Worker APIs](../refactor-049-worker-business-modules/design.md).
  Follow the [runtime contract](../../docs/architecture/RUNTIME_ARCHITECTURE.md)
  for admission, recovery and shutdown.
- [050](../refactor-050-codebase-simplification/design.md) owns the PB cutover,
  Gateway manifest, coverage decisions and reduction targets. Retain the single
  environment service, generated operation signatures and same-build deployment.
  Every change below counts once under the [050 design](../refactor-050-codebase-simplification/design.md) and [052 baseline](../refactor-052-post-271-architecture-and-simplification/design.md) accounting rules.
- Keep the existing crates and SPI. Leave new Providers, a second execution
  runtime, new registries and storage format changes out of scope. Retire
  old wire paths when switching both peers. Preserve stored user data.

## A1 Dependency and contract boundaries

The workspace graph is acyclic. Two individual imports still pull implementation
dependencies into consumers that only need a contract.

| Boundary | Change | Acceptance |
| --- | --- | --- |
| [Relay](../../talos-rs/crates/gateway/app-protocol/src/relay.rs) | Isolate Relay and its Worker authentication dependency behind an explicit feature. Enable it at the existing host, HTTP and Relay consumers. | Standalone SDK and App Protocol graphs exclude Worker gRPC and Memory. Preserve Relay's credential filtering and actor origin. |
| [Desktop ingress](../../talos-rs/crates/orchestration/service/src/desktop.rs) | Place the shared reservation value with the existing desktop contracts. Keep connection and media implementations at their adapters. | Service can use the port without pulling in `agent-client` and its Tools dependency for one return type. |
| [Gateway generation](../../talos-rs/crates/gateway/app-protocol/src/schema.rs) | Feed manifest responses into the existing schemars generator. Keep non-method roots. Hide wire-only file methods behind SDK operations for bytes, progress and cancellation. | Account for each method across JSON Schema, TypeScript and supported Rust clients. Verify method results, transfer behavior and intentional differences between clients. |

At the checkpoint, 42 of 102 distinct non-unit response names lack a
same-named JSON Schema definition across 45 methods. Check aliases and inline
schemas before classifying omissions. Start with `session/delete`, `model/list`
and `config/get`. Comparing a fixture with its own generator cannot establish
coverage.

Reuse the existing manifest for product APIs and prost/tonic descriptors for
Worker RPC. Trace Browser and Skill conversions and generated accessors to
production consumers. Remove unused exports only after checking the public
contract and 050 T1.1. Preserve validation of paths and enum values. Keep
a rejected Skill read distinct from a resolution warning. Extend the existing
[dependency check](../../scripts/check_product_dependencies.py) with isolated
product graphs so workspace feature unification cannot mask an upward edge.

## A2 Worker entry

[Library calls](../../talos-rs/crates/app/talos-worker/src/agent.rs) already
avoid a listener. They still reach admission through
[AgentHarnessRpcAdapter](../../talos-rs/crates/orchestration/agent/src/rpc.rs).
Move the shared guard and admission operations into the existing Worker-owned
execution boundary. All transports on a host share the router, Session gate,
ownership checks, execution registry and journal services. Each
[published Agent](../../talos-rs/crates/app/talos-worker/src/definitions.rs)
retains its own `Harness<P>` instance and admission gate. Library and RPC
resolve the same instance for a given Agent binding.

- Library supplies the authenticated local identity and original resource ports.
  RPC validates the wire request and binds scoped callback resources. The execution
  boundary takes typed resource handles. PB callbacks and tonic status stay
  in the RPC adapter.
- Preserve lease revocation, resource lifetime, source node, registration
  replacement, backpressure and shutdown order. RPC distinguishes preflight
  rejection from an admitted operation failure. Library preserves typed errors.

**Acceptance.** Exercise one Start, continuation and cancellation over Library,
direct gRPC and reverse Connect. Keep the existing WebSocket carrier checks.
Dropping an unconsumed permit produces no Provider effect. After a lost
acknowledgement, recover the admitted command without starting it again.
A foreign host cannot acquire the Session.

## A3 Admission and settlement

[Service admission](../../talos-rs/crates/orchestration/service/src/turn/agent_execution.rs)
consumes the real permit and replaces it with a successful placeholder.
[Task launch](../../talos-rs/crates/orchestration/service/src/turn/agent_execution/execution_task.rs)
consumes that placeholder. Transfer the admitted identity, sequence and streams
to the task once. Keep the two-phase protocol and the Worker commit before
Provider effects. Remove unused sequence arguments after checking recovery.

Each invocation yields one waiting or terminal settlement. A logical Turn can
wait repeatedly and has one terminal outcome. Keep the live result, durable
Worker fact and product receipt distinct. Route live completion, recovered
[interrupts](../../talos-rs/crates/orchestration/service/src/turn/service/interrupt.rs)
and restart through the existing [receipt consumer](../../talos-rs/crates/orchestration/service/src/turn/service/completion.rs).
Use Session, generation and source offset to resume pending business effects.
Keep product notices and the Timeline cursor separate from execution sequence.

**Acceptance.** Replay the same receipt after a disconnect or interrupted
product write. Verify that accounting, warnings, automation and queued
dispatch occur at most once and that all required effects complete.
Waiting retains the Turn. Unconfirmed cleanup retains isolation.
Compaction keeps its own accounting and cannot wait. A fork never repeats
parent settlement. Clear and delete drain pending receipts without dispatch.

## A4 Execution context

[Service](../../talos-rs/crates/orchestration/service/src/session/environment.rs)
reads the model catalog and Workspace before execution. The
[Harness](../../talos-rs/crates/orchestration/agent/src/harness/context.rs)
resolves the model again. Separate caller selection and stored binding from
the effective context used during this invocation.

The product service authorizes the target and validates creation and settings.
It supplies saved IDs, model selection, permission policy and directory intent.
Worker resolves the effective model, reasoning and Workspace under the
current binding before admission. Preserve command comparison against
[stored requests](../../talos-rs/crates/orchestration/store/src/execution/read.rs)
and keep the original causal cursor distinct from the execution cursor.
Historical reads use saved identity and remain available for retired Agents.

**Acceptance.** Compare effective inputs and Worker RPC counts before and
after the change. Remove catalog and root round trips made solely to rebuild
execution context. Preserve changed-configuration errors, same-key conflicts,
fixed Personal Agent Sessions, child model overrides and inherited defaults.
A retry reuses its admission. A new user action on the same Turn requires its
own admission. Preserve read-only access checks when loading child Sessions.

## A5 History and projection

[Turn reads](../../talos-rs/crates/orchestration/service/src/timeline/turn_events.rs)
scan Session pages and filter after decoding. [Subagent waits](../../talos-rs/crates/orchestration/service/src/subagent/control.rs)
can rebuild an entire snapshot on each progress notification. Push the Turn
and upper bound into existing Store reads. Pin the generation and committed
tail. Reuse canonical events and the existing reducer for compatible views.
Refresh a waiting snapshot when the outcome can change, on timeout or after
a gap. Keep lag reporting, authorization and client rendering with their owners.

**Acceptance.** Compare rows decoded and reducer passes for a Session with
many short Turns and one Turn spanning multiple pages. Match history,
snapshots, ordering and cursors across restart, concurrent append and generation
change. Preserve interleaved notices without feeding them to the Agent reducer.

## A6 Client recovery

A command acknowledgement and a Timeline subscription have different
lifetimes. Keep the request identity stable across retries and retain the
last consumed cursor separately. Follow the [SDK contract](../../docs/architecture/CLIENT_ARCHITECTURE.md#client-ownership).

- [TUI](../../talos-rs/apps/tui/src/stream.rs) can retry Start when the
  following subscription fails. Retain the original request and key until
  admission is known. After ACK, resume observation by Turn ID and cursor,
  including a Turn that finished before reconnect.
- [Desktop](../../talos-app/desktop/src/app-server-controller.ts) replaces
  the backend subscription ID on restart. Keep a stable renderer ID and
  translate both termination notifications and unsubscribe requests. Discard
  obsolete mappings on account changes.
- Make the replay start explicit. A zero page size currently becomes one.
  Resume from the consumed cursor or capture a live subscription boundary
  without a gap between snapshot and follow.

**Acceptance.** Fail the stream after ACK. Verify zero further Start calls
and exactly one admitted Turn. Count calls before server deduplication.
Restart Desktop with a new backend ID, deliver a lag notification and
verify recovery and unsubscribe. Check that observing a long Session avoids
one query per old event and delivers concurrent events without loss.

## Acceptance and delivery

Recheck the cited paths against the current PR head before starting a stage.
If a later change already satisfies a criterion, link its evidence and skip
the rewrite. Record the original owner, replacement, deleted path and
surviving observations in the PR. Prefer existing scenarios and independent
expected results. Run focused cases during implementation. Compare production
and test lines separately, including checked-in generated files and support code.

Before review, run the [development validation gates](../../docs/development/DEVELOPMENT.md#validation-by-delivery-stage)
and an independent architecture review against the integrated main revision.
Report unresolved issues and measured shortfalls. Review #271 with the
remaining reduction targets tracked separately under 050. Reserve
real-service E2E for release.
