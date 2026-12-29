# Turn working directory and collaboration

[FEAT-071](design.md) · [Provider transitions](acp-continuity.md) · [Delivery plan](plan.md)

## Directory contract

The Project identifies the repository. A Session owns its location across Turns. A Turn snapshots the effective directory for one invocation. A tool may address another path under the existing permission policy. These values can differ.

| Scope | Authority | Lifetime |
| --- | --- | --- |
| Project and original directory | Persisted Project ID and directory or the ordinary Session's explicit starting directory | Stable across placement. Resolve on the owning Computer. |
| Session default | Last committed working directory, optional Worktree binding and saved return location | Survives restart and changes only after verified selection. |
| Turn cwd | Canonical absolute directory selected at admission, with checkout identity and revision | Fixed for the admitted Turn, including pause, steer and recovery. |
| Tool target | Bash `workdir` or an explicit file path | One operation. A tool never changes the Session default. |
| Access scope | Existing sandbox, file policy, denied roots and approvals | Evaluated independently for the actual operation. |

### Kernel behavior

Reuse [directory resolution](../../talos-rs/crates/orchestration/service/src/sessions/service.rs) and [Git placement](../../talos-rs/crates/orchestration/service/src/turns/git_placement.rs). Keep the Project and original Session directory stable. Resolve the current binding at Turn start. A bound Worktree takes precedence. Preserve a valid nested directory. Never retarget an active Turn.

A → bind B → continue → unbind → restart must execute at A → B → B → A → A. Check shell cwd, relative reads, writes and preview. Switching directories does not copy dirty files, expand filesystem access or erase chat history. If the target is missing, use existing recovery.

## Shared placement for collaboration

Subagent inherits its parent directory by default. Swarm and Agent Work can select a Worktree on their execution Session through the same existing placement service. Scheduling and coordination of simultaneous edits are outside this feature.
