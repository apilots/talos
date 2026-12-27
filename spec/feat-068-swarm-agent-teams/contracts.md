# Swarm commands and durable state

[Design](design.md) · [Plan](plan.md)

## Inputs and authority

[Talos Client](../feat-070-talos-client/authentication.md) provides user authentication. Its proposed shared `TALOS_SYSTEM_TOKEN` is limited to artifact publication. Reject it on every Swarm operation. Require an authorized user for user-only calls. Neither user credentials nor a Session ID establish an executing role.

**Role channel.** The host exposes a private local socket only to an isolated role execution. The installed CLI connects through that socket to the launching Gateway using the SDK. The host authenticates the sandbox peer and keeps a short-lived grant in the Service handle for this Turn. Bind account, Computer, Session generation, active Turn, task, objective and plan revisions, role, assignment (for members) and allowed operations. Keep grants outside argv, environment, prompts, logs and board. Gateway rejects grants on user-only and non-Swarm calls. Service checks live scope at commit. Invalidate on Turn end, restart, revision change, reassignment or revocation. Reissue only after fresh admission checks.

Require a dedicated ACP adapter process per role execution without pooling. Isolate Kernel tool execution too. Strip shared credentials and deny access to Home login files, other roles' sockets, user control channels and alternate endpoints. Never inherit the channel into ordinary children. No fallback to user credentials or explicit Gateway overrides. Disable the role before dispatch if any boundary cannot be enforced, including on Desktop and TUI.

The initial [Store implementation](../../talos-rs/crates/orchestration/store/src/execution/swarm.rs) checks the active Turn, checkpoint, source generation and assignment inside the transaction. Waiting or cancelling callers lose access, including replay. The immutable post stores the revision, exact payload and receipt sequence. Its unique key combines task, attributed sender, assignment and request ID. Advancing the plan invalidates member bindings. On reopening the database, the host must admit a fresh handle. The role socket accepts only board read and post. The remaining operations below require separate authority.

## Implemented controls

The source Session owner uses the selected Computer and the normal authenticated Gateway connection. Service resolves the account and Session binding before Store checks ownership and the source generation. A task ID cannot confer access. Private Session IDs and execution grants stay out of owner snapshots.

| RPC | Result |
| --- | --- |
| `swarm/list` | Session eligibility and owner tasks on this Computer, newest first |
| `swarm/start` | Idempotent plan preview for an objective and client request ID, with no member Turn |
| `swarm/get` | Objective, revisions, review state, plan, reservations, member progress and latest board sequence |
| `swarm/board/list` | One ordered page with exclusive sequence cursors |
| `swarm/decide` | A durable receipt for edit, confirm, reject or cancel |

Use `talos swarm start --session S --request-id R <objective>` and `talos swarm list --session S`. Inspect one task with `talos swarm status --session S --task T`. For a decision, replace `status` with `confirm`, `reject`, `cancel` or `edit` and add `--objective-revision O --plan-revision P --request-id R`. An edit also takes `--input-file plan.json`. Keep remote authentication on token stdin. Inspect status again after a replay to see the latest state.

An explicit start creates a bounded default plan without calling a model. Service validates success criteria, a cost warning, unique member IDs and names, acyclic dependencies, one integrator and at least one verifier. A plan edit advances the plan revision and requires new confirmation. Confirmation reserves one assignment per member. For owner-started plans, Service wakes the dispatcher after commit. A second plan for the same source generation waits for the active plan to close. A host-created role-channel exercise remains reservation-only. Provisioning creates an isolated Session identity with a durable private marker before first admission. The source Workspace binding is checked again on admission. A separate writable checkout still requires authorization.

Decisions compare both revisions and bind the request ID to the submitted content. A matching retry returns the original receipt after checking current ownership. Cancellation revokes assignments transactionally and requests Harness interruption after commit. A retry can reattempt pending interruption. The receipt can still say `cancelling` after the last Turn settles. Read the latest snapshot to observe `cancelled`. Revoked roots and descendants remain private.

### Host-published assignments

The host uses a private Session root per assignment. It binds the source Provider and Workspace, checks file authority without inheriting automation ownership and selects the managed Swarm Skill once for the admitted Turn. It passes only the current revision's terminal evidence to the next member. This path grants no private CLI role. The socket contract above applies only to isolated, host-issued role executions.

The assignment ID identifies the Turn across retries. Admit a ready member and move it from `pending` to `running` in the same transaction. Accept a terminal result only from that Turn's completed final answer. Require a JSON object with a boolean `completed` and nonempty `evidence` up to 4096 bytes. An interruption, unresolved approval, malformed result or negative result stops the plan. Append evidence and settle member progress atomically. Never publish reasoning or raw tool events. `completed` describes the members' reported results. It does not prove an independently enforced read-only checkout or a verified Git revision.

A reconciliation sweep repairs lost wakes and orphaned private executions through the existing Session ownership and Harness recovery paths. Cancellation revokes first. A late result cannot advance a cancelled revision.

## Proposed operations

The following names describe intent for `talos swarm`. Finalize the generated Gateway API and names together. Authorization applies equally to CLI, SDK and UI calls. All user rows require user credentials and owner access. Read-only viewers require explicit access.

| Operation | Allowed caller | Observable effect |
| --- | --- | --- |
| `start`, `resume` | User in eligible Session | Reserve a new task or objective revision. Admit one planning Turn |
| `list`, `status`, `members` | Authorized viewer or participant | Return only visible tasks, roster, progress, pending controls and limits |
| `plan` | Bound coordinator | Save proposed split, costs and acceptance criteria at a new revision |
| `confirm` | User on trusted surface | Compare displayed plan revision, atomically confirm and record pending assignments |
| `edit`, `reject` | User | Save a validated new plan revision pending confirmation, or cancel the unconfirmed plan and task |
| `replace` | User | After stopping and cleaning up the affected assignment, propose a new member and assignment under a fresh plan. Require confirmation again |
| `discard` | User | Explicitly authorize removal of the reviewed unintegrated checkout after execution stops. Cancellation never authorizes discard |
| `board read` | Participant or authorized viewer | Read a bounded page after or before an exclusive sequence, optionally filtered by sender and recipient |
| `board post` | Bound participant | Append an attributed post with optional recipients, reply sequence, outcome and evidence |
| `message`, `model` | Authorized user | Deliver privately or change a supported idle member's model within its binding. Preserve history and brief |
| `cancel` | Authorized user | Stop one assignment or the task. Keep cleanup pending until the runtime confirms it |
| `finish` | Bound coordinator | Submit a disposition with evidence. Service verifies completeness and commits a single report |

Use `--session ID` for the source Session on user commands. Role commands derive their execution identity from the channel. Never accept sender, permission, checkout path or target Turn from a model. Use JSON stdin for local payloads, typed receipts on stdout and diagnostics on stderr. For explicit remote user commands reserve stdin for [`--token-stdin`](../feat-070-talos-client/commands.md). Require a separate `--input-file PATH` for payloads and reject stdin aliases.

Each logical write carries a stable `clientRequestId`. Existing tasks also require task ID and `expectedRevision` containing the displayed `objectiveRevision` and `planRevision`. Member controls target stable `memberId` and `assignmentId`. Derive the posting member from its grant. Recheck authorization before replay. Return the same authorized receipt on an identical retry, conflict on payload changes and disclose nothing after revocation. For a new write compare revisions at commit. Distinguish stale revision, denial, capacity and unsupported capability.

## Execution bindings

- **Member roots.** Service alone creates and binds one private root per confirmed assignment, idempotently keyed by assignment ID. Persist the binding and generation before admission. Filter these roots and descendants before ordinary `SessionQuery` counts and paging. Exclude them from direct Session access, #292 sends, `summarize_sessions` and Dream Memory reflection. Authorize inspection through Swarm. On assignment completion, cancellation or source deletion revoke access to execution, drain and archive the root. Preserve authorized history under source retention. Reuse a roster with fresh assignments and roots.
- **Workspace.** Before writes, Workspace resolves the approved repository, base commit, destination, assignment, root generation, owned paths and checkout ID. Persist the binding and verify it on admission, integration and cleanup. Enforce write scope in the sandbox. Serialize approved shared-checkout writes if safe, otherwise disable writes. Children inherit their root checkout. Require separate user authorization tied to the current checkout ID and reviewed change snapshot for discard. Refuse changed snapshots.
- **Personal Agents.** An optional #295 route uses the recipient's own Work lifecycle. Never archive or remove its private Work as a Swarm root. Team revocation closes the route and invalidates outstanding grants and pending deliveries.

## State and recovery

Keep three business records in the existing Store. Public UI shapes in [view.ts](../../talos-app/web/src/features/swarm/view.ts) are presentation inputs only.

| Record | Durable facts |
| --- | --- |
| Task and revision | Stable ID and owner, source Session and generation, objective, plan, confirmation, concurrency, budget and usage baseline, lifecycle, latest sequence, final evidence and report reference |
| Membership and assignment | Stable member ID, revision, public name and brief, role, dependencies, ownership, permitted binding, progress, pause reason, checkout reference and consumed sequence |
| Board post | Task-local monotonic sequence, revision, verified sender, resolved recipients, kind, reply reference, content, evidence and operation identity |

Also persist command receipts in the shared Store keyed by account, stable caller identity, operation, target and request ID. Store the digest and result atomically with the effect for the task lifetime. Retain deletion markers through the supported retry window to prevent resurrection. Never key replay by a transient token.

Use immutable objective revisions and stable member IDs across display-name changes. Keep board sequences increasing across resume. Preserve the historical roster for replay. Private DMs, raw transcripts, permission responses and secrets never enter the board. Reuse Session history, execution events, Workspace and live UserAction records. Expose only a checked link or authorized child transcript. A stale responder cannot be restored from an approval count.

```text
planning -> pending confirmation -> active -> completed / failed
    |                |                |
    +----------------+----------------+-> cancelling -> cancelled
terminal -> new revision in planning
```

Every plan change invalidates prior confirmation and verification. Freeze dispatch and drain superseded assignments before returning to pending confirmation. Service releases ready reservations automatically after confirmation and dependency settlement. Reject a verifier who authored any integrated change at planning and settlement. Bind successful verification to the exact integrated revision and criteria. Later changes block successful `finish` until reverified.

1. In one transaction validate scope, limits and revision, append the business effect and reserve required deliveries. Use the existing Store's command and settlement facilities, adding operation bindings as needed. Do not invoke a Provider while holding the transaction or another Session's lease.
2. Admit through Service and Harness with a stable identity derived from the saved effect and recipient. If the target is busy, retain its pending high-water mark. On terminal settlement, release or restart, reconcile undelivered effects against admission receipts. Acknowledge only the delivered sequence range. Newer posts remain eligible. Waiting for approval is distinct from completion. Repeated recovery yields one eligible continuation and one final source report per revision.
3. Park idle members without model polling. Route addressed work, review and blocker events only to eligible recipients. Collapse overlapping coordinator notifications. A deterministic stall check emits at most one monitor notice per unchanged blocked state. It cannot override a pause. Quota and authentication failures pause once. An explicit relevant user action, eligible new assignment or supported model change may resume after revalidation. Quota refresh alone never retries.
4. Enforce concurrency and budget in admission alongside existing Harness limits. Charge only usage attributable to the revision. Stop new dispatch at exhaustion and disclose remaining work. Cancellation wins over pending sends. Interrupt only the targeted assignments (all for task cancellation), retain unresolved cleanup and retry it, reject late effects and preserve unlanded changes. Leave a paused member visible and allow explicit replacement after cleanup.
5. Reject overlapping write ownership or serialize it. Current children resolve checkout ownership to the root. Enable isolated writes only after a separate checked workspace binding exists. Verify the base, source, destination and clean state before authorized integration. Record the resulting revision. Block removal with unintegrated changes unless the user explicitly authorizes discard. A conflict pauses affected writes until the revised plan is confirmed.

## Presentation

Keep the original card, composer checklist, overview, roster, board, graph and member drill-down. Use [the scoped data source](../../talos-app/web/src/features/swarm/source.ts) to adapt authorized projections. Poll authorized snapshots during planning, pending confirmation, active work and cancellation. Stop on terminal state or access loss. Discard cached data on identity or authorization changes. Key by connection, Computer, Session, Swarm, revision and page. On reconnect reload the confirmed snapshot and page from the last committed sequence. Keep graph layout, filtering, selected tab and playback speed local. Label a partial history range and load earlier pages before claiming full replay. Do not infer verified completion from a page of recent posts.
