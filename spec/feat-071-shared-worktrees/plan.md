# FEAT-071 implementation plan

[Design](design.md) · [Phase 0.5 baseline](phase-05.md) · [ACP verification](acp-continuity.md)

Reuse existing CLI, Skill, placement, permission and execution paths. Do not add UI entry points or change multi-Session coordination.

## 1. Expose the existing Session operations

### 1.1 CLI · implemented

[talos-cli](../../talos-rs/apps/cli/src/lib.rs) exposes status, list, bind and unbind. Each requires an explicit `--session`. Bind requires an absolute path on the execution host. The CLI forwards [GitWorktreeRequest](../../talos-rs/crates/common/types/src/worktree.rs) through the existing SDK, preserving JSON and errors. The wire format and ACP guard are unchanged.

### 1.2 Server authorization · implemented

The [private system path](design.md#local-client-authorization) allows these four operations on eligible local Standard Sessions across owners. Public listeners, remote routing, generic system RPC, invalid or rotated credentials, inherited history, Primary, Work, child and private Swarm targets remain excluded. Desktop keeps its existing user login.

### Verification of 1.1 and 1.2

- [CLI](../../talos-rs/apps/cli/src/cli_tests.rs), [SDK](../../talos-rs/crates/gateway/sdk/src/connection_tests.rs), [listener](../../talos-rs/crates/gateway/http/src/server/tests/files.rs) and [Service](../../talos-rs/crates/orchestration/service/src/turns/git_placement_tests.rs) cover the four commands, invalid selectors, unavailable paths, busy and denied requests, credential rotation, artifact publication, target eligibility and real Git bindings.
- An isolated SharedServer probe used a separate SDK process, a pinned private TLS listener and disposable Git checkouts. List, bind, status and unbind succeeded for both Kernel and Codex ACP Sessions before native startup. A generic Computer request was denied. This tested the Server path locally. Repeat inside the packaged Docker environment at cutover.
- This baseline predates the native transitions and deferred CLI requests below.

### 1.3 Complete idle management · implemented

- `talos worktree create --session S [--name payment-fix] [--base main]` creates and binds in one placement. Reuse the existing name allocator, branch prefix, provider preview and operation receipt. Default to HEAD. Accept a full branch ref or a unique short name. Keep the old checkout and its files on replacement. A missing checkout can recover from the original Git directory only when the stored common directory matches.
- `talos worktree remove --session S --checkout /repo/B --merged-into refs/heads/main` requests removal of a released checkout. The existing permission panel lets the authenticated owner approve or cancel within 15 minutes, even without a running Turn. The system bearer can request but cannot decide. The Kernel tool no longer offers direct removal.
- [Approval handling](../../talos-rs/crates/orchestration/service/src/workspace/worktree/approval.rs) reuses the existing operation receipt, idle maintenance and host reconciliation. An active Turn or another process holding the Session lease defers the operation. A rejected preflight, including an unavailable source, requires a fresh request. Recheck the pinned checkout and destination, integration and cleanliness before normal Git removal. Preserve the branch. No branch deletion flag.
- [Service tests](../../talos-rs/crates/orchestration/service/src/turns/worktree_approval_tests.rs) use disposable Git repositories and SQLite. Cover replacement and recovery, owner decisions, cancellation, expiry, approval during and after busy periods, duplicate wake, restart, drift and unsafe targets. Chat tests exercise idle confirmation and cancellation. An isolated probe persisted a running child Turn and verified the approved request waited for it to finish.
- A separate SDK process on the private TLS listener exercised create, unbind, removal request, system decision refusal and branch retention with Kernel and Codex ACP before native startup. The owner approved via the service. Packaged Docker and warm native transitions remain separate checks.

## 2. Switch an existing Session · implemented

- Reuse [Turn cwd](execution.md) for Kernel. Check A → B → omitted B → unbind A → restart A in a real Session. Inspect actual file writes, preview and two conversation-only facts.
- For [ACP](acp-continuity.md), implement and validate Codex and Claude exact Fork, then Agy close and Resume. Test each through Talos, including a warm adapter, return to A, old history and interrupted activation. Retain the current refusal on an unsupported move.
- Test the recovery warning independently with a missing checkout. Test a missing source and unavailable adapter with confirmed and declined recovery, no silent context loss and no edit. Simulate a lost fork response with the original directory still present and exercise the same recovery control. A failed transition must never silently redirect the next write.

## 3. Enable conversation and retire the Kernel mutation tool · implemented

- Record and settle [deferred requests](design.md#existing-session-flow) before queue dispatch. Verify retry, competing input, cancellation, stale results, restart and one requested continuation. Test an already queued message during bind and unbind, refreshed cwd, immediate UI busy error and both settings of --continue with no duplicate user message. Do not defer UI recovery.
- Deliver one built-in Skill. Check plain Chinese and English requests, current Talos ID on reused ACP processes, queries, create-and-edit, bind, unbind and confirmed removal. Use a non-login shell for the managed Codex PATH. Verify restricted sandbox access separately before rolling out to those environments. Verify no unrelated network grant. Unavailable CLI or denied transport must return an actionable failure.
- Use the [shared CLI and Skill](design.md#remove-the-kernel-tool) on both providers. Keep existing composer, overview and recovery behavior and verify shared placement for Subagent, Swarm and Agent Work without new scheduling.

For each change run the affected packages with `just test -p <package>` using an isolated Home and disposable Git repositories. Check generated artifacts on wire changes. Run `pnpm --dir talos-app check:repo` on frontend changes.

## Candidate verification

- The four [real provider runs](acp-continuity.md#talos-integration-results) used separate Git repositories and private service state. The web checks cover the existing management surfaces, explicit recovery and internal continuation visibility.
- [Switch tests](../../talos-rs/crates/orchestration/service/src/turns/worktree_approval_tests.rs) exercise receipt reuse, conflict, terminal status and a queued input. [Native tests](../../talos-rs/crates/app/talos-base/src/assembly/acp_worktree_tests.rs) exercise successive forks, late writes, a lost response and owner-only recovery.
- Keep the permission and packaging matrix separate from provider continuity. Restricted Bash and external harnesses may deny the CLI. Do not relax sandbox policy, generate credentials or use direct Git commands to make these checks pass.

- The isolated conversation probes asked the four agents to use Worktree by name in Chinese or English, bind an existing checkout and write a relative file. Each supplied its own Talos Session ID. The first Turn returned pending with neither checkout modified. Settlement admitted one continuation and only B contained the file. These runs used a private SharedServer attachment and permitted commands, including explicit one-time approvals where required. They do not measure spontaneous Skill selection on every model.
### Restricted Kernel Bash follow-up

- Use the matching CLI on the configured tool PATH. Require normal one-time approval for a standalone literal Worktree command with the current Talos Session ID. Keep the existing private listener, SDK credentials, switch settlement and removal confirmation. No additional route or credential.
- macOS Seatbelt and Docker arm64 Bubblewrap 0.9.0 ran the actual CLI through the tool registry in disposable environments. A private TLS test handler checked Desktop login and Server bearer requests separately for status and deferred bind with a space in the path. Cross-Session, compound and direct socket attempts produced no privileged requests. Docker ran as the non-root image user with no network, no-new-privileges and the updated Compose profile.
- A separate macOS run used the real Gateway, Service and a temporary Git repository with the Server credential. List, bind, status, unbind, create and unbind returned the expected saved placement. The container probe verified transport with fixture responses. Independent external ACP sandbox policies remain provider-owned.
- Refresh the [Compose seccomp profile](../../deploy/docker/talos-server/README.md#embedded-browser-and-terminal-management) with the Server. Unsupported hosts must fail closed. Recheck on deployment targets with custom seccomp profiles or disabled user namespaces.
