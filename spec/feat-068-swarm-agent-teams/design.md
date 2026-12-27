# Session Swarm and shared board

**feat-068 · Draft** · [Issue 279](https://github.com/apilots/talos/issues/279) · [Registry](../REGISTRY.md) · [Delivery plan](plan.md)

Run `/swarm <objective>` in a conversation to coordinate one task across named participants. Review the split, confirm it and inspect progress and evidence from that Session. Keep the current Provider. Completing a task leaves the conversation usable for ordinary Turns.

The [Web UI](../../talos-app/web/src/features/swarm/index.ts) uses the same [owner API](contracts.md#implemented-controls) as the TUI and CLI. The Swarm menu sits beside Subagents on supported Standard Sessions. It opens the current team's overview, board and members or the objective form. Discovery checks the selected Computer, authenticated source and protected System Skill. Ordinary chat stays available without that Skill.

The initial plan assigns a worker, an integrator and a verifier in order. Each uses the same Provider and Workspace as the source Session, with an independent private Session identity. The host publishes terminal evidence to the board. These Sessions share the checkout. A role description cannot enforce read-only access or certify a Git revision.

## Who owns what

| Capability | User intent | Lifetime and authority |
| --- | --- | --- |
| Subagent | Delegate a bounded piece to a child | The [Harness](../../talos-rs/crates/agent/harness/src/subagent/admission.rs) checks a running caller and child scope. A child inherits the Agent and Provider |
| Swarm | Split one objective, coordinate ownership and verify the integrated result | The source Session owns a task, roster, ordered board and objective revisions. A task survives individual Turns |
| [Agent Work](../feat-067-agent-work/design.md) | Address another Personal Agent or delegate durable work | The recipient owns its Primary, execution, permissions and private Work. Team membership governs peer routes |
| Git worktree | Isolate a checkout | [Workspace policy](../../talos-rs/crates/orchestration/service/src/workspace/worktree/service.rs) owns placement, integration and removal |

Swarm and the proposed Agent Work (#295) are sibling product features above the existing [shared Harness](../refactor-058-harness-extraction/design.md). A Swarm roster grants no Personal Agent Team membership. Ordinary delegation never opens a board.

## From command to result

1. The selected Computer resolves an eligible source Session and the managed [Swarm Skill](../../talos-rs/crates/action/skills/builtins/swarm/SKILL.md). Web, Desktop, TUI and `talos swarm` use the shared SDK and authenticated Gateway. If a Provider also handles the slash command, the interactive client offers a choice.
2. [Service](../../talos-rs/crates/orchestration/service/src/swarm/dispatch.rs) uses [Swarm rules](../../talos-rs/crates/orchestration/swarm/src/workflow.rs) to build a reviewable plan. The owner can edit the plan through the CLI. No model call or member execution occurs before confirmation.
3. The [Store](../../talos-rs/crates/orchestration/store/src/execution/swarm.rs) persists the exact revision, reservations, receipts and board. After confirmation the local host admits one ready assignment at a time through the existing Harness. A recovery sweep can resume pending work.
4. The host records the final structured evidence and member status in the same transaction. Only completed dependencies release the next assignment. The source Session remains available for ordinary conversation.

## One Skill for Kernel and ACP

[FEAT-070](../feat-070-talos-client/commands.md#system-skill-resources) owns registration, materialization, discovery, selection and delivery to both providers. Catalog visibility never activates a team. Each admitted member receives a normal `SkillSelection` and a brief with prior evidence for its revision. The Skill describes how to work and report results. It conveys no owner credentials, board write access or additional tool authority.

## Scope

The Web panel uses typed SDK snapshots for overview, board and members. Owner controls and evidence follow the [same contract](contracts.md) across clients. Cross-provider routing, private messaging, alternative checkouts and budget enforcement require separate designs. Swarm does not depend on Agent Work.
