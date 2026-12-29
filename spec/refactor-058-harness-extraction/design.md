# Extract the shared Agent Harness

**refactor-058 · Active** · [Registry](../REGISTRY.md) · [Source baseline](https://github.com/apilots/talos/commit/5a60a587cd46fce9696c557ea2bdc6e97d4c0f76)

**Required before [#295 Agent Work](../feat-067-agent-work/design.md).** Land and verify this refactor independently. It preserves the behavior of ordinary Sessions, dedicated Agent conversations, Subagents, [#292](../feat-067-agent-work/communication.md) and Automation. No new Agent features, Session kinds, storage migrations, public endpoints or configuration belong to this change.

## Problem and decision

One [Talos Computer](../archive/2026/refactor-056-server-worker-boundary/design.md) already runs a single [execution runtime](../../docs/architecture/RUNTIME_ARCHITECTURE.md). Today the directory named `agent/harness` contains the stateless `talos-agent` contracts and event pipeline. Stateful execution lives in `talos-service::turns`. Its [TurnService](https://github.com/apilots/talos/blob/5a60a587cd46fce9696c557ea2bdc6e97d4c0f76/talos-rs/crates/orchestration/service/src/turns/service.rs) also references product Sessions and Timeline. Moving the whole directory would reverse the Service dependency.

Move the current `agent/harness` directory to `agent/core`, retaining the package name `talos-agent`. Extract the existing execution implementation into **`talos-harness`** at the vacated path. Keep one runtime, one queue and one admission path. Move code and its focused tests together. Delete the superseded implementation and forwarding code when callers switch.

## Target layout

Paths are relative to `talos-rs/crates`. Bracketed future modules provide context only.

```text
app/talos-base/             Host composition, concrete Providers and shutdown
connections/                Computer directory, leases and Relay edge
gateway/                    Protocol adapters and Gateway
orchestration/
  service/src/              Product facade, access, Agent definitions and resource policy
    sessions/               Session CRUD, scope, history and settings
    turns/                  Public Turn commands and product settlement
    automation/             Goal and Loop policy, schedules and receipts
    timeline/               Product projection, replay and subscriptions
  store/                    Product records, journal, command replay and transactions
  agents/                   [#295] Personal Agent, Team and Work rules
  swarm/                    [Separate design] Higher-level team coordination
agent/
  core/                     talos-agent · Provider SPI and event pipeline
  harness/src/              talos-harness · shared execution runtime
    driver.rs               Execution resources and ownership
    instances.rs            Bound Provider lookup
    session_gate.rs         Local admission and cleanup with session_gate/
    admission.rs            Start, resume, command replay and handoff
    settlement.rs           Live input, interruption and execution cleanup
    subagent/               Tree authorization, child execution and outcomes
    queue/                  Reservation, dispatch, Steer and release
    invocation/             DefaultAgentHarness<P> and journal integration
    context.rs              Execution context and resource binders
    resources.rs            Invocation bindings, child inheritance and release
    recovery.rs             Interrupted execution and journal replay
  kernel/                   Built-in execution engine
  provider-kernel/          Kernel adapter
  provider-acp/             Shared ACP adapter
  provider-{claude,codex,pi,antigravity}/
action/                     Tools, permissions, sandbox, skills and plugins
cognition/memory/           Memory model and contracts
common/                     Shared types, Agent protocol and run control
infra/                      Storage infrastructure and platform services
```

Links to code that moves are pinned to the source baseline. The names above group responsibilities. Keep small operations together. Leave the entry binaries, transport contracts and unrelated modules in place.

## Dependency direction

- **Host.** [`talos-base`](../../talos-rs/crates/app/talos-base/src/assembly/host.rs) builds the concrete Provider adapters and attaches the same execution runtime to Service. Keep `Bare`, `Management`, `ManagementJournal` and `Live` capabilities and the existing single-attachment check. Only a live host may execute. Connections remains optional for remote access.
- **Product.** Gateway calls Service. Service owns authentication, access, product policy and public effects. It calls Harness with an authorized operation. Future `talos-agents` supplies collaboration rules to Service. A Swarm may use scoped child control. Neither feature is required to build or run Harness.
- **Execution.** Harness depends on `talos-agent`, existing shared contracts and `talos-store` execution APIs. It may use the existing tool control contracts. Production code cannot import Service, Gateway, the host, Agents, Swarm, concrete Provider adapters or SQL drivers. Existing test fixtures may inject SQLite faults using dev dependencies. Keep `AgentHarness` in [agent-protocol](../../talos-rs/crates/common/agent-protocol/src/port.rs) and `AgentProvider` and `AgentSession` in `talos-agent`. Preserve the stateless Provider boundary.
- **Persistence.** Store owns queries and transactions. Service and Harness use their respective product and execution APIs. They share the same history, Session identities and generations. Use the same in-process Store handles. No runtime callback from Store, mirrored state, extra projection, synchronization queue or database. The existing [Timeline index](../../conf/migrations/sqlite/0001_init.sql) points at execution events by offset and stores product notices separately. Service acknowledges delivery once via [the existing cursor](../../talos-rs/crates/orchestration/store/src/execution/timeline/delivery.rs).

Update the [workspace](../../talos-rs/Cargo.toml), explicit path dependencies including [Gateway test dependencies](../../talos-rs/crates/gateway/core/Cargo.toml), module references and architecture documentation in the implementation change. Extend [dependency checks](../../scripts/check_product_dependencies.py) and [source boundary checks](../../scripts/check_service_boundaries.py) to cover the new locations. Keep the bans on Store and SQL in `talos-agent` and concrete Providers. Check `talos-harness` separately so it can use execution Store APIs. Do not allow transports, Providers or Store to import Harness.

## Execution boundary

The public surface of the extracted crate consists of the operations its callers use today. Preserve the existing typed inputs, resource guards, command identities and outcomes. Keep Session gates, private queues, invocation internals and concrete Provider handles behind that surface.

| Existing responsibility | Service and host retain | Harness takes |
| --- | --- | --- |
| [Turn start](https://github.com/apilots/talos/blob/5a60a587cd46fce9696c557ea2bdc6e97d4c0f76/talos-rs/crates/orchestration/service/src/turns/start.rs) and [admission](https://github.com/apilots/talos/blob/5a60a587cd46fce9696c557ea2bdc6e97d4c0f76/talos-rs/crates/orchestration/service/src/turns/admission.rs) | Actor, scope, first Session creation, product rollback, configuration and authorization | Pin and verify the Session, reserve capacity, replay the command, run the pre-commit guard and start the invocation |
| [ExecutionCore](https://github.com/apilots/talos/blob/5a60a587cd46fce9696c557ea2bdc6e97d4c0f76/talos-rs/crates/orchestration/service/src/turns/driver.rs) and [resources](https://github.com/apilots/talos/blob/5a60a587cd46fce9696c557ea2bdc6e97d4c0f76/talos-rs/crates/orchestration/service/src/turns/resources.rs) | Definition updates, workspace and file authorization, tool policy | Bound instance lookup, Session handles, resource binding and inheritance, cancellation and cleanup |
| [Queue](https://github.com/apilots/talos/blob/5a60a587cd46fce9696c557ea2bdc6e97d4c0f76/talos-rs/crates/orchestration/service/src/turns/queue/dispatch.rs) and [live input](https://github.com/apilots/talos/blob/5a60a587cd46fce9696c557ea2bdc6e97d4c0f76/talos-rs/crates/orchestration/service/src/turns/invocation/input.rs) | User commands, automatic dispatch eligibility and product notifications | Ordered reservation, start or Steer, durable admission, Provider delivery and release on rejection |
| [Invocation](https://github.com/apilots/talos/blob/5a60a587cd46fce9696c557ea2bdc6e97d4c0f76/talos-rs/crates/orchestration/service/src/turns/invocation/mod.rs) | Provider construction in the host, model and permission choices in product policy | Execute, suspend, resume, compact, fork native state, drain and shut down through the existing Provider SPI |
| [Completion](https://github.com/apilots/talos/blob/5a60a587cd46fce9696c557ea2bdc6e97d4c0f76/talos-rs/crates/orchestration/service/src/turns/completion.rs) and [recovery](https://github.com/apilots/talos/blob/5a60a587cd46fce9696c557ea2bdc6e97d4c0f76/talos-rs/crates/orchestration/service/src/turns/recovery.rs) | Delivery cursor, Timeline visibility, notices, Agent metadata, title, memory eligibility, Goal and Loop settlement | Durable execution events, terminal and waiting facts, interrupted execution and journal replay |
| [Session tools](https://github.com/apilots/talos/blob/5a60a587cd46fce9696c557ea2bdc6e97d4c0f76/talos-rs/crates/orchestration/service/src/turns/tools/mod.rs) | Ordinary Session discovery, authorization, forwarding policy and public responses | Shared start and live input operations, scoped child control and execution facts |

### Runtime calls

1. **Admit.** Service resolves the selected Computer and Session. It supplies the trusted context, binding, resources and a stable command when required. Harness resolves `ProviderInstanceKey::for_session`, acquires ownership and rechecks current execution state. Reuse [resource binders and the existing pre-commit guard](https://github.com/apilots/talos/blob/5a60a587cd46fce9696c557ea2bdc6e97d4c0f76/talos-rs/crates/orchestration/service/src/turns/context.rs) to revalidate mutable product constraints. Keep the guard alive through admission.
2. **Run.** Harness opens or resumes the selected Provider Session. Kernel and ACP use the same admission, input and lifecycle rules. Unsupported operations fail before admission where the capability is known. Command replay confirms durable admission only. A subsequent delivery failure remains observable and cannot authorize a duplicate start.
3. **Settle.** Retain the existing journal and event reducer. Harness hands off the admitted event stream, settlement and cleanup guard to one Service consumer. The handoff transfers the existing handles without copying events or opening a second subscription. Service keeps the delivery tracker, Timeline writer, notices and completion path together. Preserve the order of child directory refresh, projection checks, delivery acknowledgement and publication. Harness never advances the product cursor. Keep delivery acknowledgement distinct from product settlement. Never start dependent work while holding the predecessor's lease.
4. **Recover.** The host uses its existing startup and maintenance entry points. Harness reconciles interrupted execution under Session ownership. Service then applies outstanding product effects idempotently. Preserve generation checks and recovery without a connected client. Keep transport and subscription handling above Harness.

### Removing reverse dependencies

Split mixed files by the responsibilities above. Move the execution portion of `TurnService` with its gates and queue. Leave the `TalosService` entry methods in Service. Pass the prepared binding and scoped resource callbacks in place of `SessionService`, workspace services and Agent catalog references. Use the existing instance keys and bound Harness handles instead of looking up a product Agent from execution code.

Move the existing `InstanceHarnesses` lookup and `create_agent_harness` factory together. Keep definition changes and Provider selection in Service. Harness is stateful and accesses Store directly. Core remains stateless with respect to product and execution storage. Check direct dependencies on SQL, product crates, files, memory, model implementations and concrete Providers separately from the allowed Store edge.

Keep file access, tool policy, title generation, reflection, workspace services and `SessionToolControl` in Service. Reuse `AgentWorkspaceLock` for workspace guards. Keep read-only queue inspection separate from mutating recovery.

### Resource and scheduler ownership

Remove the host callback interface. Base assembles one live runtime. Service validates Session, Agent, Provider and workspace identity before granting file handles. Harness binds those handles for the invocation, owns the single active resource map and releases the binding on guard drop. A child inherits the parent's authorized file handles only within its workspace and receives no parent automation authority. Preserve live attachment checks and keep the resources needed by detached child admission alive through that operation.

Service owns the one Goal and Loop scheduler, including its running state, stop signal and in-flight scan. Base enables it on Server and Desktop only. Keep foreground advancement and the external scheduler check. Stop scheduling and join the active scan before draining execution and delivery. Direct shutdown must also stop scheduling. Do not add a second scheduler, liveness flag or Store.

## Subagent behavior

Subagent control belongs to Harness. Preserve [AgentControl](../../talos-rs/crates/action/tools/src/subagent.rs) and the [existing admission rules](../fix-013-subagent-admission/design.md). The caller must be live and authorized within its tree. Spawn inherits the Provider instance, Agent binding, workspace and permission scope. Validate an optional model override against that Provider. Check depth before creation and active capacity at durable admission. Roll back an unstarted child even if the caller drops the request.

A child starts through the same bound Turn path. Send input only to a running child. Follow-up starts another Turn on the child. Wait and list use existing snapshots and terminal notifications. Interrupt the exact child Turn. Native ACP delegation does not automatically register a Talos child.

After #295, eligible Standard and Work Sessions use this same capability. Primary stays restricted. A peer request goes through the receiving Agent's own Primary. The refactor introduces none of those new product policies.

## Verification and exit criteria

#295 can begin once the extraction is merged, the following behavior is verified and ordinary callers no longer require Service-private execution modules.

| Check | Evidence required |
| --- | --- |
| Dependency graph | The core package name is preserved. The new Harness is independently buildable without Agents or Swarm. Retired source paths have no remaining consumers. Host wiring uses one execution runtime. Service, Provider and transport dependency checks pass |
| Ordinary execution | Existing Kernel and ACP cases cover start, replay, live input, waiting, resume, cancellation and restart with the same Session and Turn identities |
| Child execution | Existing tree tests retain scope, depth, capacity, rollback, follow-up and terminal observation. #292 still distinguishes independent roots from child control |
| Recovery | Reopen an existing home after interrupted delivery. Recover once, preserve Timeline order and avoid a duplicate Provider call or automation occurrence |
| Host lifecycle | Direct, relayed and embedded calls converge on the same local runtime. Shared-home ownership, non-live modes, drain and resource release retain their existing behavior |

Move the relevant existing tests with their owners. Share execution fixtures such as `FakeProvider` through Harness test support. Keep product fixtures and automation lifetimes in Service. Separate only the fault hooks needed at the execution boundary. Add coverage only for uncovered cross-crate boundaries. Preserve public API schemas, wire values, persisted bindings, paths and command replay keys.

## Remaining risks

The highest risks are mixed product and execution lock lifetimes, losing an attachment during shutdown, and accepting a durable input twice after an uncertain delivery. Verify these with the existing admission, shared-home and recovery fixtures. Any requirement for a new storage format, Provider protocol or second coordinator calls for a scope review before implementation.
