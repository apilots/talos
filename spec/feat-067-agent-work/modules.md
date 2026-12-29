# Agents crate and execution boundaries

[Overview](design.md) · [Primary Turns](events.md) · [Outcomes](outcome-rules.md) · [Recovery](recovery.md)

## Crate ownership

[refactor-058](../refactor-058-harness-extraction/design.md) provides the shared runtime. Add one product crate, `talos-agents`. Keep the public [Agent facade](../../talos-rs/crates/orchestration/service/src/agents/facade.rs) in Service. Ordinary Sessions bypass collaboration rules.

| Owner | Responsibility |
| --- | --- |
| `app/talos-base` | [Assemble](../../talos-rs/crates/app/talos-base/src/application_runtime.rs) Gateway, concrete Providers, Service and Store. Enable maintenance and coordinate shutdown |
| `orchestration/service` | Authenticate, resolve scope, build trusted inputs, dispatch Turns, publish visible results and run [Automation](../../talos-rs/crates/orchestration/service/src/automation/scheduler.rs) |
| `orchestration/agents` · #295 | Apply Team and Agent rules, select decision context, validate the Primary's four actions and commit request, Work and result transitions through [AgentStore](../../talos-rs/crates/orchestration/store/src/agent/mod.rs) |
| `agent/harness` | [Own live execution](../../talos-rs/crates/agent/harness/src/lib.rs), gates, resource lifetimes, the user queue, Subagents, Provider invocation and recovery |
| `agent/core` · `talos-agent` | Define [Provider and Session contracts](../../talos-rs/crates/agent/core/src/provider.rs), identity keys and the event pipeline. Kernel and ACP implement the same SPI |
| `orchestration/store` | Own queries, transactions, journal, command replay and Timeline positions. Use the existing database |

### Cargo dependencies

![Selected direct Rust dependencies](assets/agent-dependencies.svg)

Service and Agents are peer product modules. [Service](../../talos-rs/crates/orchestration/service/Cargo.toml) calls Agents for rules and Harness for execution. Neither imports Service or the other. [Base](../../talos-rs/crates/app/talos-base/Cargo.toml) wires the runtime through Service. Keep concrete Providers out of both product crates and [Harness](../../talos-rs/crates/agent/harness/Cargo.toml). Extend the [dependency checks](../../scripts/check_product_dependencies.py) to enforce these edges. Swarm is independent.

### Execution boundary

Service supplies the [authorized Session](recovery.md#root-binding), resources and command identity. Harness owns [binding and release](../../talos-rs/crates/agent/harness/src/resources.rs), resolves the [existing instance](../../talos-rs/crates/agent/harness/src/instances.rs) and invokes [AgentHarness](../../talos-rs/crates/common/agent-protocol/src/port.rs). Service reuses the [installed AgentStore](../../talos-rs/crates/orchestration/service/src/agents/facade.rs) during settlement. Harness carries trusted origin metadata. Only `talos-agents` interprets decisions and peer routes.

### Subagent calls

The [tool binding](../../talos-rs/crates/orchestration/service/src/turns/resources.rs) supplies scoped [child control](../../talos-rs/crates/agent/harness/src/subagent/mod.rs) where enabled. [Spawn and follow-up](../../talos-rs/crates/agent/harness/src/subagent/admission.rs) use `start_bound`. [send_message](../../talos-rs/crates/agent/harness/src/subagent/control.rs) targets a running descendant or the running direct parent. Children inherit the Standard or Work root and report within their tree. Only the Work root reports to its owner. A peer delivery switches to the recipient's Primary and Provider. Native ACP delegation creates no Talos child by itself.

## How a request runs

1. Service resolves the [fixed conversation](../../talos-rs/crates/orchestration/service/src/agents/conversation.rs). Reuse [first Turn setup](../../talos-rs/crates/orchestration/service/src/turns/start.rs) for ownership, creation, replay and rollback. A direct answer takes one Primary Turn and creates no Work.
2. Harness [admits the Turn](../../talos-rs/crates/agent/harness/src/admission.rs) and hands one `AdmittedRun` to [Service](../../talos-rs/crates/orchestration/service/src/turns/admission.rs). The existing writer drains events and the single settlement receiver. Keep its cleanup guard and [internal delivery cursor](../../talos-rs/crates/orchestration/service/src/turns/delivery.rs).
3. Service settles [each committed effect](#settlement-order) through Agents. A local assignment reserves its Work root and pending start together. A peer request addresses the recipient's Primary. Commit before [public presentation](recovery.md#primary-history).
4. After source ownership is released, Service claims the saved operation, checks the destination and [submits it](events.md#trusted-origin). Never hold the source lease while acquiring another Session. A [return](outcome-rules.md#returning-to-primary) enters the same path.

### Settlement order

[Local input](../../talos-rs/crates/agent/harness/src/queue/dispatch.rs) drops its completion receiver after admission. [Cleanup](../../talos-rs/crates/agent/harness/src/settlement.rs) can advance the user queue before [final delivery](../../talos-rs/crates/orchestration/service/src/turns/timeline_writer.rs). Two changes are required for #295.

- **One settlement path.** On Primary and Work roots, wake the existing [pending settlement handler](../../talos-rs/crates/orchestration/service/src/turns/completion.rs) from `consume_run` after final delivery and stream removal, even with no completion listener. Signal completion before acquiring any new lease. Route direct, queued, internal, resumed and recovered Turns through that handler. Do not add a second listener or settle twice via `spawn_turn_completion`. Route [queue observation](../../talos-rs/crates/orchestration/service/src/turns/queue/route.rs) through the same handler. Serialize with existing [reconciliation](../../talos-rs/crates/orchestration/service/src/turns/recovery.rs). A lost wake or failed delivery follows [normal recovery](recovery.md#failure-boundaries).
- **Primary ordering.** Release live resources promptly. Defer automatic Primary queue advancement to Service until the preceding terminal effect is settled. Under [SessionGate](../../talos-rs/crates/agent/harness/src/session_gate.rs), block every new Primary Turn, including manual queue starts and automation, while any earlier terminal in this generation is unsettled. Check the journal even before its delivery cursor catches up. Enforce this in the [admission transaction](../../talos-rs/crates/orchestration/store/src/execution/write.rs) for new starts and retries, after resolving duplicates. Keep user entries queued. Allow exact live responses and stop. After settlement, Service rebuilds context and calls the existing [dispatch_user_queue_if_head](../../talos-rs/crates/agent/harness/src/queue/mod.rs) before internal sends or automation. Do this on recovery too. Never wait for delegated execution. Standard and Work retain normal cleanup.

Extend [PendingEffect](../../talos-rs/crates/orchestration/store/src/execution/timeline/mod.rs) with the source sequence and distinguish waiting from terminal in the [existing query](../../talos-rs/crates/orchestration/store/src/execution/timeline/delivery.rs). Waiting exposes the live control and settles only that receipt. For a terminal, read [settlement](../../talos-rs/crates/orchestration/store/src/execution/read.rs) and [checkpoint](../../talos-rs/crates/orchestration/store/src/execution/turn/checkpoint.rs) for the same Session, generation, Turn and terminal sequence. Both APIs currently resolve the latest generation. Pass the expected generation to each, match `last_sequence` and recheck the generation at commit. Never compare a sequence to an offset or Timeline cursor. Retry incomplete reads. A stale generation cannot produce effects. Reuse the committed action on replay.
