# Swarm commands and durable state

[Design](design.md) · [Plan](plan.md)

## Implemented controls

The source Session owner uses the selected Computer and the normal authenticated Gateway connection. Service resolves the account and Session binding before Store checks ownership and the source generation. A task ID cannot confer access. Private Session IDs stay out of owner snapshots. Artifact publication credentials cannot perform Swarm operations.

| RPC | Result |
| --- | --- |
| `swarm/list` | Session eligibility and owner tasks on this Computer, newest first |
| `swarm/start` | Idempotent plan preview for an objective and client request ID, with no member Turn |
| `swarm/get` | Objective, revisions, review state, plan, reservations, member progress and latest board sequence |
| `swarm/board/list` | One ordered page with exclusive sequence cursors |
| `swarm/decide` | A durable receipt for edit, confirm, reject or cancel |

Use `talos swarm start --session S --request-id R <objective>` and `talos swarm list --session S`. Inspect one task with `talos swarm status --session S --task T`. For a decision, replace `status` with `confirm`, `reject`, `cancel` or `edit` and add `--objective-revision O --plan-revision P --request-id R`. An edit also takes `--input-file plan.json`. Keep remote authentication on token stdin. Inspect status again after a replay to see the latest state.

An explicit start creates a bounded default plan without calling a model. Service validates success criteria, a cost warning, unique member IDs and names, acyclic dependencies, one integrator and at least one verifier. A plan edit advances the plan revision and requires new confirmation. Confirmation reserves one assignment per member. Service wakes the dispatcher after commit. A second confirmation for the same source generation conflicts until the active plan closes. Provisioning creates an isolated Session identity with a durable private marker before first admission. The source Workspace binding is checked again on admission. A separate writable checkout still requires authorization.

Decisions compare both revisions and bind the request ID to the submitted content. A matching retry returns the original receipt after checking current ownership. Cancellation revokes assignments transactionally and requests Harness interruption after commit. A retry can reattempt pending interruption. The receipt can still say `cancelling` after the last Turn settles. Read the latest snapshot to observe `cancelled`. Revoked roots and descendants remain private.

### Host-published assignments

The host uses a private Session root per assignment. It binds the source Provider and Workspace, checks file authority without inheriting automation ownership and selects the managed Swarm Skill once for the admitted Turn. It passes only the current revision's terminal evidence to the next member.

The assignment ID identifies the Turn across retries. Admit a ready member and move it from `pending` to `running` in the same transaction. Accept a terminal result only from that Turn's completed final answer. Require a JSON object with a boolean `completed` and nonempty `evidence` up to 4096 bytes. An interruption, unresolved approval, malformed result or negative result stops the plan. Append evidence and settle member progress atomically. Never publish reasoning or raw tool events. `completed` describes the members' reported results. It does not prove an independently enforced read-only checkout or a verified Git revision.

A reconciliation sweep repairs lost wakes and orphaned private executions through the existing Session ownership and Harness recovery paths. Cancellation revokes first. A late result cannot advance a cancelled revision.

## Execution bindings

Each confirmed assignment gets a private root on the selected Computer. Existing Session checks protect the source account, workspace, generation, Provider and execution eligibility. The reservation must still be live when the Harness commits admission. Management-only hosts and relays cannot dispatch. Private roots and descendants are excluded from ordinary Session APIs, search, cross-Session delivery and artifact targets, including after source retirement.

## State and recovery

The [SQLite migration](../../conf/migrations/sqlite/0003_swarm.sql) extends the shared Store. Every task has a plan and a start request ID. Edits and decisions are scoped to the task, operation and request ID. A reused ID with a different payload conflicts. The private root marker remains independent of the source task so removal never publishes a transcript.

The host appends at most one board result per assignment. Use `talos swarm board --session S --task T` to read the latest page. Supply either `--after-seq N` or `--before-seq N` for an exclusive cursor. Pages contain 1–50 requested entries in increasing order, with the latest sequence and a flag indicating more entries. Reads have no side effects.

## Presentation

The [Web provider](../../talos-app/web/src/features/swarm/SwarmProvider.tsx) scopes queries to connection, Computer and Session. Render the confirmed plan and live member progress from SDK snapshots. Keep the board paginated, show pending cleanup until settlement and allow cancellation retries. Never infer execution authority from text or a visible menu.
