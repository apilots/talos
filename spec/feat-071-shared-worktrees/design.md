# Shared Worktrees for Kernel and ACP

**FEAT-071 · Implementation candidate** · [Baseline b47a05e11](https://github.com/apilots/talos/commit/b47a05e11ae6d18009cc43f29a0090755bd44192) · [Delivery plan](plan.md) · [Measured behavior](phase-05-results.md)

The conversation lets a user say “从 main 新建一个 worktree，修复支付测试” in an existing chat. The current Agent understands the request and uses a built-in Skill. It calls `talos worktree` with the current **Talos Session ID**. After the switch, the same conversation continues in the verified checkout. The Project stays fixed.

No extra model call, host intent classifier, custom IPC, Turn credential or new management UI. Users coordinate shared checkouts. Keep existing Git and service checks without adding cross-Session locks, ownership transfers or conflict resolution.

## Product contract

A user can ask either Agent where it will edit, create and bind a Worktree, switch to an existing one, replace it with a new one, unbind while keeping files, or explicitly remove an unused copy. The same visible Talos Session should continue when possible. A successful response names the actual branch and full path. Wait for a confirmed switch before continuing the requested edit.

| Existing entry | Expected journey |
| --- | --- |
| [New chat](../../talos-app/web/src/features/chat/hooks/useComposerGitPlacement.ts) | Keep the current project composer choice. Place on first send before the first provider call. A draft creates nothing. |
| Conversation | “Create a worktree from main for the payment fix and update its tests.” Both Agents use the same built-in Skill. Hold the edit until the new destination is verified. Ask about ambiguous targets. |
| [Recovery warning](../../talos-app/web/src/pages/chat/useSessionWorktree.ts) | Keep Rebind / Unbind above the composer if a saved checkout disappears. Restore the original directory when possible. Preserve drafts and history. Recovery must work even if the Agent cannot start. |
| [Terminal](../../talos-rs/apps/tui/src/turn_request.rs) | Respect the explicit cwd, preserve nested directories and honor saved bindings on resume. |
| [Existing Session overview](../../talos-app/web/src/app/layouts/SubagentsMenu.tsx) | Use the existing top-right list. Show project, branch or detached HEAD and selectable full checkout path. Keep Subagents. No additional management UI. |
| Delegation | Reuse the same Session placement operations for inherited or separate checkouts. |

**Eligibility.** Use [Session directory resolution](../../talos-rs/crates/orchestration/service/src/sessions/service.rs) and `git/checkout/read` on the owning Computer. Offer Worktree actions only for a Git-backed Project Session or an ordinary Session explicitly bound to a Git directory. A project label, implicit Agent Workspace or path in a message is insufficient. Hide Git controls for plain folders and unknown state. A saved unavailable binding still warrants recovery. Check again at execution.

## Shared operation path

```mermaid
flowchart TD
  K[Kernel] --> S[Built-in Worktree Skill]
  A[ACP] --> S
  S --> C[talos worktree with explicit Talos Session ID]
  C --> G[SDK and Gateway]
  G --> M[Session management]
  UI[Existing recovery UI] --> M
  M --> W[WorktreeService on the owning Computer]
  P[Composer and trusted coordination] --> W
  W --> Q[Query or operation result]
  W --> B[Session checkout binding]
  B --> D[Next Turn cwd or native transition]
```

### CLI and Skill

Reuse [Artifacts targeting](../../talos-rs/crates/action/skills/src/prompt.rs). [Kernel](../../talos-rs/crates/agent/provider-kernel/src/execution.rs) and [ACP](../../talos-rs/crates/agent/provider-acp/src/prompt/skills.rs) already supply the Talos Session ID. Include a short built-in Worktree instruction and concrete command example on eligible Turns, even without explicit Skill selection. Use the existing portable System Skill projection on ordinary Git Turns. Require the managed document and the current local Gateway. Refresh the example per Session even on a warm adapter. Never substitute a native ACP ID. Missing or blank `--session` is a CLI error.

| Example with illustrative ID | Service action |
| --- | --- |
| `talos worktree status --session S` | Status returns the saved checkout and unavailable flag. A null checkout means unbound. |
| `talos worktree list --session S` | List available checkout paths and branch information, including detached state. |
| `talos worktree bind --session S --checkout /repo/B` | Rebind to an absolute path on the execution Computer. Replace any existing binding in one operation. |
| `talos worktree unbind --session S` | Restore the saved starting location. Keep files and branch. |
| `talos worktree create --session S --name payment-fix --base main` | Resolve a unique ref using existing Git choices. Reject ambiguity. Reuse CreateWorktree and the existing name allocator. |
| `talos worktree remove --session S --checkout /repo/B --merged-into refs/heads/main` | Separately confirm a released target, preserve its branch and apply the additional checks below. |

Use the [typed Gateway request](../../talos-rs/crates/common/types/src/worktree.rs) through the SDK. Return JSON for scripting. Status and List can also return the latest removal decision. Use the returned checkout and matching List entry for a branch. Never infer a successful move from a CLI exit alone. Preserve existing UI request semantics and regenerate schemas when the wire contract changes.

### Local client authorization

Desktop reuses the current authenticated [client](../feat-070-talos-client/authentication.md). Explicit remote connections remain user-authenticated. Docker uses the existing Server bearer for Worktree management on the issuing private TLS listener only. Use the existing `POST /v1/git/worktree/manage` route with a dedicated SDK path for LocalSystem. Keep generic app dispatch user-only. Reuse [artifact authentication](../../talos-rs/crates/gateway/http/src/server/auth.rs) and [routing checks](../../talos-rs/crates/gateway/http/src/server/computer_routing.rs).

[Private route registration](../../talos-rs/crates/gateway/http/src/server/mod.rs) mounts this endpoint once in `client_routes()` so the public computer router inherits it. Extract either the existing SelectedActor or a verified local system principal at the handler. Preserve rejection of system credentials outside the issuing private listener. Resolve the saved root via Session storage and check local execution support, owner access, project and Standard kind. Reject inherited read-only history, Primary, Work, Subagent and private Swarm Sessions. Reuse the artifact authentication mechanism only. Artifact destination eligibility is broader.

The system principal may select any eligible local Standard Session on that Server, including another user's. Resolve the persisted target and its workspace on the Server. Preserve the system actor and use the saved owner only for executing the scoped operation. Never bootstrap an operator login. Reject remote Computers, routing overrides, public or relay access, private Sessions and unsupported actions. No independent user or Turn identity is encoded by `--session`. Destructive consent remains separate. For removal use the authenticated owner decision below. LocalSystem cannot answer a removal request.

#### How `TALOS_SYSTEM_TOKEN` works today

1. **Issue.** When a SharedServer attaches its [private Gateway](../../talos-rs/crates/app/talos-base/src/local_gateway.rs), the host initializes one opaque bearer in memory. [SystemToken](../../talos-rs/crates/gateway/http/src/server/auth.rs) uses the prefix `talos_sys_` and 32 OS-random bytes encoded as 64 hex digits. It carries no user, Session, Turn or expiry claims. The same runtime reuses the secret across attachments. A new runtime generates a new one. Finishing a Turn does not revoke it.
2. **Deliver.** [HarnessGateway](../../talos-rs/crates/common/types/src/harness_gateway.rs) supplies the Home and private loopback TLS URL plus the Server bearer to network-enabled managed Standard [Kernel Bash](../../talos-rs/crates/action/tools-sandbox/src/manager.rs) and [ACP launches](../../talos-rs/crates/agent/provider-acp/src/lib.rs). A child that inherits the environment can reuse the bearer. The registration under `$TALOS_HOME/run/gateways` describes the port, certificate and Server mode. It stores no bearer. Personal Desktop uses its current login instead.
3. **Verify.** The SDK selects the registered local attachment and verifies its certificate. The issuing private listener checks the route and compares the bearer in constant time. Only `POST /v1/artifacts` and `POST /v1/git/worktree/manage` receive a host-scoped system principal. Computer and source-peer routing headers are rejected. The SDK requires user authentication for ordinary app requests. Neither a public URL nor a Relay hop confers this local identity.
4. **Limit.** Possession permits artifact publication and six Worktree operations (status, list, rebind, unbind, create and request removal) on eligible local Sessions. The [earlier Docker probe](phase-05-results.md) predates the Worktree allowance. Generic RPC with this credential still returns HTTP 401. Never print, persist or relay the environment value.

## Existing Session flow

```mermaid
flowchart TD
  CLI[Worktree command] --> Read{Query?}
  Read -->|Yes| Result[Return result]
  Read -->|Switch| Active{Turn active?}
  Read -->|Remove| Approval[Record request for owner approval]
  Approval --> Approved{Approved and idle?}
  Approved -->|No| Wait[Wait or report refusal]
  Approved -->|Yes| Remove[Revalidate and remove once]
  Active -->|No| Apply[Apply under existing idle management]
  Active -->|Yes| Pending[Record request and return pending]
  Pending --> Stop[Skill ends this Turn without dependent edits]
  Stop --> Idle{Settled successfully and idle?}
  Idle -->|No| Hold[Report failure or hold for recovery]
  Idle -->|Yes| Apply
  Apply --> OK{Binding and provider verified?}
  OK -->|No| Hold
  OK -->|Yes| Result
  Result -->|Verified switch with requested work| Next[Continue at new cwd once]
```

- **CLI contract.** The Skill requests `--defer` on bind, unbind and create during a Turn. Removal uses the separate approval flow below and accepts neither flag. Add `--continue` only for a user-requested follow-up after create, bind or unbind. Both flags default to false. For example, `talos worktree create --session S --name payment-fix --base main --defer --continue` means “create and edit”. The same command without `--continue` means “create only”. No intent inference by the host. A typed `defer` envelope carries `clientRequestId`, `continueTask` and one of the three permitted changes. Immediate requests retain their original shape. Use a CLI-generated ID per invocation, reused for transport retries. Before allocating a name, deduplicate by Session, active Turn and normalized command including base, omitted name, canonical target and continuation flag. Reuse the recorded name and operation. Reject a client request ID reused with different input. Reject mismatches, unsupported flags and defer without an active Turn. Keep immediate responses unchanged. Deferred responses include a stable operation ID and pending status. Expose final success, failure or cancellation by ID on status and the existing timeline.
- **Immediate requests.** [Management](../../talos-rs/crates/orchestration/service/src/workspace/worktree/git_checkout.rs) requires idle for writes. Preserve the active-Turn busy error. Keep recovery UI immediate and idle-only.
- **Conversational change.** Accept one pending change for the target Session's current active Turn through an explicit deferred mode. The service derives that Turn from current state. Capture the latest completed user message ID in the same write as the request. Save the original checkout identity, operation ID and intended change before acknowledging. Later steering cannot replace the continuation source. Reuse the same operation on retry. Reject a different overlapping change. Return promptly. The Skill issues a standalone command, reports pending and ends the Turn. A pending response cannot stop an already running shell. No filesystem isolation is promised.
- **Settlement.** Apply only after successful settlement and before dispatching more input for that Session. Reuse [settlement](../../talos-rs/crates/orchestration/service/src/turns/completion.rs), Session maintenance, [placement notices](../../talos-rs/crates/orchestration/service/src/turns/git_placement.rs) and [operation receipts](../../talos-rs/crates/orchestration/store/src/execution/worktree.rs). Check the pending change on automatic and manual queue starts. Cancel it on failed or cancelled Turns. [TurnCleanupState::release](../../talos-rs/crates/agent/harness/src/settlement.rs) must defer automatic queue advance for a Standard Session with pending placement before releasing ingress. Reject fresh and manual dispatch during settlement. Rebuild the queued BoundSession from the latest saved context, including the original directory after unbind, before resuming dispatch. Follow the existing Primary queue refresh pattern. Never use an old cached cwd on rejection or recovery. Recheck access, the saved binding and the original repository identity before any change. Read the indexed settlement and continuation admission without loading an entire Turn. On restart reconcile recorded effects before retry. Never dispatch from an old receipt after a later switch.
- **Continue.** Management alone ends with its actual result. Only an explicit remaining user task may start a follow-up Turn. Reuse Turn idempotency keyed by the completed operation. Carry the original task reference and verified destination, never replay the create command or consume unrelated queued input. Block continuation on failure or uncertainty. Use a host-originated Turn with the server-recorded source Turn and message reference, verified path, branch and base commit, never a caller-supplied prompt, with no synthetic user bubble. Dispatch the authorized continuation before advancing unrelated queued input in FIFO order. Reconcile its stable identity on restart.

## Recovery and cleanup

For normal moves verify both the checkout and [provider transition](acp-continuity.md) before publishing the new binding. Preserve the previous binding on failure where possible. If native or Git state is uncertain, block edits and show the existing recovery warning even when the old directory still exists. Expose a transition-blocked reason through Status. Never quietly revert to writing in the Project. Unbind never deletes. Recheck the exact confirmed path, repository, branch and HEAD before [removal](../../talos-rs/crates/orchestration/service/src/workspace/worktree/remove.rs). Reject main, occupied, changed, dirty, untracked, ignored-local-data or unintegrated targets. Never force deletion.

[Kernel cwd and collaboration](execution.md) define how the same binding feeds existing execution paths. Subagent, Swarm and Agent Work do not need separate Git implementations.

**Unavailable checkout.** Rebind or create can use the saved Project or original Git directory when it still resolves to the saved Git common directory. Update both directory-change preview and mutation validation for this case. Never infer a new repository. If the old native history cannot be opened, offer a confirmed context reset through the existing recovery actions. Keep the old binding on refusal. See [ACP recovery](acp-continuity.md).

**Removal.** Removal is independent of Turn settlement. Require an explicit `--merged-into` fully qualified branch or remote tracking ref (wire field `mergedInto`), distinct from the target branch. Resolve it to a commit in the same repository before requesting confirmation. Reject missing, ambiguous, self-referential or unverifiable refs. A CLI remove request starts a confirmation for the specified checkout, never a direct deletion. Return the operation ID with pending approval and release the CLI. Store the target snapshot server-side in the removal record. Reuse the authenticated UserAction response for the owner to approve that ID, never an Agent flag. If an authenticated interaction is unavailable, refuse the operation. Bind the one-time owner's confirmation to the requesting Session, operation, canonical path, common directory, branch, HEAD and integration destination ref and OID. The system caller can request confirmation but cannot grant it. Consume the decision once under maintenance after approval. An authenticated owner approval is required on Desktop and Docker. Save `pendingApproval` with a 15-minute decision window in `worktree_operations.removal_json` and release all locks. The existing chat permission panel sends `respondRemoval` independently of any active Turn. Settlement alone leaves that state untouched. Refusal, expiry or cancellation ends it without removal. An authenticated approval durably marks the operation approved and immediately attempts idle maintenance. If busy, retry after settlement. Both paths and restart recovery use the same receipt and idle check, so a concurrent wake cannot execute twice. Never fail solely because the requesting Turn settled before approval. On execution recheck all fields, reject sparse or assume-unchanged entries and require a clean porcelain status including all untracked and ignored entries. Require HEAD reachable from the pinned integration destination, independent of the branch being kept. Reject detached, unknown or changed targets. Preserve the branch. The existing host reconciliation tick retries approved requests after busy periods or restart.

**Restricted access.** For an attached Standard Kernel Session under Ask for Approval with restricted networking, the normal single-use Bash approval covers one standalone literal `talos worktree` invocation. Launch the CLI directly under [Seatbelt or Bubblewrap](../../talos-rs/crates/action/tools-sandbox/src/manager.rs) without the Gateway environment. In this mode it validates the command and returns the arguments over stdout. Only a successful, complete match to the approved arguments can proceed. The [host](../../talos-rs/crates/app/talos-base/src/local_gateway.rs) parses the original arguments with the same CLI library, checks the current Talos Session ID and calls the existing private route via the pinned SDK attachment. A response from an arbitrary shell cannot initiate this flow.

Keep the existing deferred switch and separate removal confirmation. Reject explicit endpoints, other Sessions, shell expressions and compound commands from the handoff. All network-restricted Kernel commands omit the Gateway environment, including ordinary shell commands. The handoff adds no generic RPC, network grant, fallback credentials or user-facing command. ACP owns its shell and continues to use the normal managed CLI attachment. Its independent restrictions still apply.

## Remove the Kernel tool

The [portable Skill](../../talos-rs/crates/action/skills/builtins/worktree/SKILL.md) replaces the model-facing tool, its action schema, registration and default policy entry. [WorktreeControl](../../talos-rs/crates/action/tools/src/worktree_control.rs) exposes only checkout inspection for Kernel admission and tool validation. The local [WorktreeService](../../talos-rs/crates/orchestration/service/src/workspace/worktree/service.rs) implements it directly. Historical tool events remain readable. Never re-execute a legacy pending invocation as a CLI request.

The [deferred switch](../../talos-rs/crates/orchestration/service/src/workspace/worktree/deferred.rs) uses a separate envelope key in the existing receipt table. The execution journal gates new admissions while the operation is outstanding. The host's existing reconciliation tick runs idle maintenance after settlement and on restart. A stable operation ID ties together the placement, timeline notice, optional continuation and `talos worktree status --session S --operation ID`. Rebuild queue bindings from the saved Session after placement. The continuation uses a host-assigned Turn and message ID, so ordinary human messages keep their existing provenance and the web chat can omit the internal continuation instruction.
