# Session Swarm and shared board

**feat-068 · Draft** · [Issue 279](https://github.com/apilots/talos/issues/279) · [Registry](../REGISTRY.md) · [Delivery plan](plan.md)

Run `/swarm <objective>` in a conversation to coordinate one task across named participants. Stay in that Session to review the split, steer work, answer questions and see one verified result. Keep the current Provider. Completing a task leaves the conversation usable for ordinary Turns.

The [Web UI](../../talos-app/web/src/features/swarm/index.ts) uses the same [owner API](contracts.md#implemented-controls) as the TUI and CLI. The Swarm menu sits beside Subagents on supported Standard Sessions. It opens the current team's overview, board and members or the objective form. Discovery checks the selected Computer, authenticated source and protected System Skill. Ordinary chat stays available without that Skill.

The first execution path previews a deterministic Worker → Integrator → Verifier plan, then uses separate private Harness Turns on the source Provider and Workspace after confirmation. Members run serially and the host publishes terminal evidence. [Isolated role calls](plan.md#controlled-exercise) remain a separate capability. Mixed Providers, parallel checkouts, interactive role commands in automatically dispatched Turns and independent verification of an immutable revision are follow-up work. No migration from unpublished draft databases is assumed.

## Who owns what

| Capability | User intent | Lifetime and authority |
| --- | --- | --- |
| Subagent | Delegate a bounded piece to a child | The [Harness](../../talos-rs/crates/agent/harness/src/subagent/admission.rs) checks a running caller and child scope. A child inherits the Agent and Provider |
| Swarm | Split one objective, coordinate ownership and verify the integrated result | The source Session owns a task, roster, ordered board and objective revisions. A role can outlive one Turn |
| [Agent Work](../feat-067-agent-work/design.md) | Address another Personal Agent or delegate durable work | The recipient owns its Primary, execution, permissions and private Work. Team membership governs peer routes |
| Git worktree | Isolate a checkout | [Workspace policy](../../talos-rs/crates/orchestration/service/src/workspace/worktree/service.rs) owns placement, integration and removal |

Swarm and the proposed Agent Work (#295) are sibling product features above the existing [shared Harness](../refactor-058-harness-extraction/design.md). A Swarm roster grants no Personal Agent Team membership. Ordinary delegation never opens a board.

```text
Direct access or Talos Connections relay
  Selected Computer
    Web / Desktop / TUI --------------------------- SDK --+
    Kernel or ACP agent -> swarm Skill -> talos swarm     |
                                         talos-cli -> SDK-+
                                                          |
                                          Gateway -> TalosService
                                                      |-- Swarm rules
                                                      |-- Agent Work rules
                                                      |-- shared Store
                                                      +-- Harness (including scoped child control)
                                                            +-- Agent Provider
                                                                  |-- Kernel -> Tool Runtime
                                                                  +-- ACP -> external agent
```

The [single-node runtime](../refactor-056-server-worker-boundary/design.md) owns all effects on the selected Computer. Relay only transports requests. Service authorizes and dispatches. A small `orchestration/swarm` module owns task rules. Keep SQL and atomic transitions in `orchestration/store`. Harness, concrete Providers and the CLI have no dependency on Swarm rules. Reuse the existing runtime, delivery cursor and queue. No Swarm daemon, custom Worker RPC, MCP server or second executable.

## From command to result

1. **Activate.** In eligible Standard Sessions, Web and TUI resolve explicit user input before native slash passthrough. For native slash passthrough, raw Enter blocks until the user chooses Talos or Provider. Talos calls `swarm/start` once without `sendTurn`. Provider sends the literal input once. An empty Talos objective opens the Web form or TUI inline prompt. Cancellation sends nothing. Preserve native behavior when Talos Swarm is unavailable. Model output, history, quoted text and other Skills cannot activate Swarm. `talos exec "/swarm ..."` stays literal. The explicit CLI entry is `talos swarm start --session ID` with an objective.
2. **Preview.** The host previews criteria, named responsibilities, dependencies, workspace sharing and cost before running any member. A model-planned split is a future extension. The user can edit or reject it. No execution members start before confirmation of the exact plan revision. A changed split, expanded access or new objective requires new confirmation.
3. **Dispatch.** Service reserves assignments atomically with confirmation. After releasing source ownership it rechecks scope and automatically admits each ready assignment once, even if the planning Turn has ended. Members use their own Provider, permissions and checkout policy. Record accepted, running and completed separately. Let the user ask about progress without resubmitting work.
4. **Coordinate.** Members post attributed updates, handoffs, questions and evidence. Resolve mentions to authorized recipients at commit. A dependency can unblock a waiting member. An informational post alone creates no Turn. A private user message or approval stays on the addressed surface. Scope corrections supersede stale assignments and reach affected members.
5. **Verify.** One integration owner combines accepted changes. A verifier independent of the authors checks the integrated revision against the original criteria. Findings return to the responsible member. Changes invalidate earlier approval. Finish only after fresh verification or report an explicitly incomplete result. Preserve failed and skipped checks, unresolved blockers, touched files, verified revision and measured usage. Missing usage is unknown. Verification grants no permission to merge, publish or deploy.
6. **Close or resume.** A stop freezes new dispatch, drains outstanding work and preserves history, evidence and checkouts. Reuse a roster and board by opening a new objective revision with a visible boundary. Reauthorize standing members. Old events stay readable and cannot settle new work.

## One Skill for Kernel and ACP

Activate the system Skill on demand. Registration makes the document discoverable. Starting Talos, opening or restoring a Session and discussing Swarm leave it inactive. The Talos `/swarm` entry checks the System selector and saves a preview. Only admitted provider Turns need the body. Subsequent admitted roles can request it when needed. A direct `$swarm` Skill mention can load instructions through normal selection but cannot start a task, confirm a plan or issue a role. Reuse the existing selection and deduplication path for each request.

Swarm supplies one built-in `talos-rs/crates/action/skills/builtins/swarm/SKILL.md` for decomposition, briefs, routing, review and reporting, plus the explicit Session activation condition. Reuse [PluginManager](../../talos-rs/crates/action/plugin/src/manager/system_skills.rs) for System resources and [talos-skills](../../talos-rs/crates/action/skills/src/lib.rs) for discovery, selection, enablement and limits. The existing Goal and Loop entries are specific to automation. FEAT-070 stage 5 owns the shared resource list and one-time loading. Swarm adds no automation mode, installer, filesystem root or separate loader.

Kernel uses [LocalSkillProvider](../../talos-rs/crates/action/skills/src/prompt.rs). Follow the shared [Talos Client](../feat-070-talos-client/commands.md#on-demand-delivery) delivery decision for ACP. Use verified native loading or a single bounded injection on verified absence of native discovery. Require the shared ACP adapter to advertise and resolve portable Skill selections. Disable the route on disabled, shadowed, missing or uncertain Skill delivery. Each Skill remains independently selectable. A document conveys instructions only. The host binds a role to an admitted Turn separately.

Use the existing [talos binary](../../talos-rs/apps/tui/src/main.rs) and [talos-cli library](../../talos-rs/apps/cli/src/lib.rs). Add `swarm` under `Mode::Gateway`. The CLI makes typed SDK calls, prints structured receipts and exits. No Home lease or local database. UI clients call the same Gateway operations through their SDK. They never launch a shell or compose a coordinator Turn. See [command and state contracts](contracts.md).

Both coordinators and members need independent capability checks. Verify Skill delivery, permitted CLI execution, launching Gateway reachability, caller binding and required workspace restrictions. Respect sandbox denial. If a role cannot run, explain why before dispatch. Never change Provider silently. Do not parse assistant prose or terminal output as commands.

### Execution routes

- A live, authorized same-Provider caller may use ordinary child control for bounded subtasks. A child has no independent peer authority. Changing a model cannot switch Providers.
- **Proposed default.** For each confirmed assignment Service creates a dedicated, private member root on the same Computer with the approved Provider, model and permissions. This supports either Kernel or ACP without Team membership or a live parent. Gate dispatch on [Session isolation and workspace checks](contracts.md#execution-bindings). No generic `session/send` forwarding.
- **Optional #295 integration.** Enable only after authorized Personal Agent routing exists. A Standard Session has no implied Team grant. Service needs explicit user authority to contact the recipient's Primary. The recipient chooses its own Work. Bind only an eligible executing Work, keep Primary free of shell execution and child spawning, and expose only authorized returns. Recheck Team restrictions on every hop. Swarm does not depend on this route.
- Native ACP subagents remain provider-private. Swarm observes only the assigned participant's authorized results. CLI availability alone proves neither member identity nor permission to operate on another Session.
