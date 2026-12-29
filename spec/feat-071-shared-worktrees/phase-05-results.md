# Phase 0.5 results · 2026-12-28

[Procedure](phase-05.md) · [Authorization](design.md#local-client-authorization) · [Delivery gates](plan.md) · [Tested main](https://github.com/apilots/talos/commit/cfa33b73a6b29be45bee1a2b11709bbf21402296)

**Historical baseline.** Earlier proposals and rollout criteria below are historical. See the [current design](design.md) and [archived experiments](admission-proof.md).

**Partial verification. Keep cutover blocked.** Kernel preserved the conversation and wrote at the expected location after real binding changes. All three native adapters preserved short histories across moves. Talos refused all three ACP unbinds. The existing credentials, sandbox policies and a pending response alone cannot support the proposed Agent path.

## Scope and controls

- Built the matching CLI and hosts from `cfa33b73a` for macOS and Linux arm64. Desktop used the real personal app-server over stdio and private TLS, including device login and Computer enrollment. No GUI automation. Docker Engine 28.5.2 ran the Server as a non-root user with the repository seccomp profile and no-new-privileges.
- Used disposable Talos Homes, Git repositories, local Cloud and Connections services, test accounts and container storage. Provider tests used configured test identities. Agy required the existing credential context. Its CLI data and logs were redirected to the temporary profile. An empty Home alone could not authenticate.
- A denotes the original checkout, B a linked checkout and B/pkg a subdirectory. Place different markers at the same relative path. Check physical cwd, marker content and the actual relative output on disk at each step. For live recall, introduce one random fact in A and another in B, omit them from subsequent requests and check assistant text. Controlled model runs check history delivery separately.
- The current CLI has no `worktree` command. Tests used existing authenticated Worktree management, real artifact operations and a separately identified inert pending response. No new endpoint, privilege, production code or persistent deployment configuration was added.

## A · Host access

| Actual caller and policy | Observed | Decision |
| --- | --- | --- |
| Desktop user CLI | Signed out and expired cache exited 1. After device approval, status, publish and list exited 0. Wrong account and an old bearer after cache removal returned 401. | Reuse the current verified login. Never auto-login as another user. |
| Desktop Kernel Bash | Full Access and Approve For Me with the requested risk approval reached a disposable loopback listener and ran CLI status successfully. Ask For Approval with allow-once still got EPERM, zero listener connections and CLI exit 1. | Command approval does not guarantee a network grant. Restricted access is blocked in this configuration. |
| Docker Kernel Bash, Full Access | System artifact publication exited 0 before and after restart. Status and list exited 1 requiring user auth. A real system bearer calling `git/worktree/manage` via `/v1/app/request` returned 401. | The existing private path works for publication only. |
| Docker Kernel Bash, Ask For Approval | Explicit refusal ran no command. Allow-once failed during sandbox initialization before Bash. The seccomp probe passed. A separate Bubblewrap 0.9.0 mount probe failed with “Failed to make / slave” and EPERM. | No conclusion about in-sandbox network access. Reproduce on a supported runner with the same restrictions before accepting this mode. |
| Direct ACP shell, macOS | Supplied the test Home, local URL and matching CLI to a separate artifact-list probe against another test Session of the same user. Claude and Agy exited 0. Codex exited 1, cause unresolved. | This setup tests shell access only. Managed ACP credential delivery and Docker ACP remain open. |

An older CLI found on PATH lacked the artifact subcommand. Pin the host-matched binary with the existing tool environment path configuration and check its capabilities before interpreting failures as auth errors.

## B · Identity and scope

- The private listener returned 401 for a bad bearer and 400 for a system publication with a Computer override. The public route rejected a synthetic system credential with 401. A different authenticated user querying the first user's Worktree got 404.
- A system publication from one Docker Session to another Session of the same owner succeeded. The shell received no Session or Turn ID variables. Neither the current Desktop login nor the [Server bearer](design.md#how-talos_system_token-works-today) proves which Turn launched a command. Adding selector variables would still leave them forgeable.
- [Gateway lifetime tests](../../talos-rs/crates/app/talos-base/src/local_gateway_tests.rs) verify reuse within a host and rotation on a new host. The live restart exercised fresh publication. It did not replay the old secret against a second live Server.
- **Blocked.** No scoped Worktree invocation exists on this baseline. Cross-Session selector substitution, delayed children, warm multiplexing, private children, receipt replay and expiry across hosts must pass against the proposed scope. Keep generic routes user-only.

## C · First write after pending

The representative disposable command `sh ./proposal && printf continuation > after` returned pending with exit 0 from the first process. No real proposal, Git change or relocation occurred. The next command wrote in A on Desktop and Docker Kernel with controlled model requests and on all three live direct ACP adapters. Desktop Kernel also allowed a delayed write.

**Failed as a barrier.** A follow-up tool check cannot govern the rest of one shell command. Prove a management-only invocation with no independent write channel from the start. Reject combined work when this cannot be enforced. Still outstanding are parallel tools, native edits under automatic approval, exact consent, a settled cursor and one continuation after commit under cancellation, restart or lost acknowledgement.

## D · Placement and conversation

### Talos Kernel

| Host and model | Steps in one Talos Session | Evidence |
| --- | --- | --- |
| Desktop, live DeepSeek `deepseek-flash` | A → idle Rebind B → omitted B → idle Unbind A → restart A | 5/5 cwd, marker, relative output and recall checks passed. Final assistant messages contained both facts after return and restart. Output files held marker data only. |
| Desktop, controlled model | Same | 5/5 placements. Previous facts were present in model requests. |
| Docker, controlled model | Same | 5/5 placements. Previous facts were present in model requests. |

These were Full Access location controls. Rebind and Unbind used the existing authenticated user path after settlement. A tool reply can precede idle and management can still return `409 activeTurnRunning`. The controlled runs also admitted a second owner for B after release and preserved tracked edits and untracked data in A. No arbitrary per-Turn cwd API was added or tested.

Docker first-Turn creation from `refs/heads/main` read the committed marker, left the dirty original alone and retained the created checkout on unbind. A bare `main` was rejected with 400 in this request. Resolve the user's base against existing Git choices and pin the commit before placement.

### Live ACP on macOS

Direct probes used A → B → B/pkg → A → cold reopen A. The client chose allow-once where offered. Each successful row checked all five cwd values, markers, actual file locations and conversation facts. IDs are symbolic within each row.

| Adapter | Direct operation | Direct evidence | Through Talos Desktop |
| --- | --- | --- | --- |
| Codex CLI 0.174.0, codex-acp 2.14.1 | V2 Fork N1 → N2 → N3 → N4, reopen N4 | 5/5 with shell writes. A prior file-tool-only request produced no file. | Initial B passed, idle Unbind 409, next edit B |
| Claude Code 2.1.326, claude-agent-acp 0.117.1 | V2 Fork N1 → N2 → N3 → N4, reopen N4 | 5/5 with native reads and edits | Initial B passed, idle Unbind 409, next edit B |
| Agy 1.6.4 | V1 warm close and Resume N1 at each destination, cold Load N1 | 5/5 with native reads and edits | Initial B passed, idle Unbind 409, next edit B |

For all six V2 moves, replay the source and use an explicit cursor after the final assistant response. Mapping a settled Talos Turn to that boundary still needs integration evidence. For V1, retaining the ID required reopening at the destination.

The three Talos probes used Approve For Me and first-Turn `bindWorktree`. After the idle conflict, status stayed at B. A separate follow-up recalled the original fact and wrote only in B. This is evidence of consistent refusal. No managed ACP move, release of B or cross-directory recall occurred. Preserve the guard until [integration checks](acp-continuity.md#regression-and-release-checks) cover the actual round trip, restart, compaction, stale callbacks and interrupted transitions.

## E · Ownership and recovery

S1 started at B/pkg, wrote there and went idle with no managed binding. S2 claimed B successfully. The next S1 Turn failed with 409 before its second output. An attempt to change the bound directory via legacy `currentDirectory` returned 400. Protect the linked root on first admission and retain the nested cwd independently.

[Checkout claims and receipts](../../talos-rs/crates/orchestration/store/src/execution/worktree.rs) already share an execution transaction. [Native bindings](../../talos-rs/crates/orchestration/store/src/execution/native_bindings.rs) have a separate save path. [Retirement](../../talos-rs/crates/orchestration/store/src/execution/write.rs) removes binding and operation records. Extend the existing transaction and preserve ownership before retirement. Crash injection across native effects and local commit, retained Swarm ownership and authenticated handoff remain unproven.

## Regression evidence and limits

Two filtered `just test` runs with ACP and Server features passed 93/93 and 130/130, covering 176 distinct tests after deduplication. They included Gateway, SDK, sandbox environment, ACP Skill and cursor, Kernel, Service, Store, preview and Swarm fixtures. An earlier nested temporary repository discovered the outer Git checkout and an exploratory run reported a Nextest leak. Both final selections passed with temporary roots outside the checkout. The full suite was outside this run.

To repeat both selections, use a disposable Home and point TMPDIR outside any parent Git checkout. Run the following from the repository root.

```sh
for selection in \
    'test(/private_server_publication|worktree|git_placement|local_gateway|system_(token|client|artifact)|gateway_(attachment|credential)|acp_skill_tests|connection_tests|native_tests|preview_tests|swarm::dispatch_tests|tool_execution_tests|checkout|restricted_network/)' \
    'test(/acp_skills_follow|private_agent_processes|swarm_skill_injected|::native::tests|cursor|approval|command_replay|checkout|retire|session_reset|native_binding|bind_worktree|active_worktree|worktree|sandbox.*network|gateway_environment/)'
do
    just test -p talos-base -p talos-service -p talos-sdk -p talos-gateway-http -p talos-agent-kernel -p talos-agent-provider-acp -p talos-tools-sandbox -p talos-store -p talos-tools --features talos-base/acp,talos-base/server -E "$selection" || exit 1
done
```

Only sanitized outcomes are retained. No raw credentials, provider transcripts or personal paths are required for the [remaining checks](phase-05.md). Unknown request counts, unobserved writes and untested failure paths do not count as passes.
