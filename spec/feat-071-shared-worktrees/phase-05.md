# Phase 0.5 · Worktree verification

[Design](design.md) · [Measured baseline](phase-05-results.md) · [Delivery](plan.md)

**Verified on main.** [Kernel](../../talos-rs/crates/agent/provider-kernel/src/execution.rs) and [ACP](../../talos-rs/crates/agent/provider-acp/src/prompt/skills.rs) supply the current Talos Session ID to the [Artifacts Skill example](../../talos-rs/crates/action/skills/src/prompt.rs). The [Artifacts CLI](../../talos-rs/apps/cli/src/artifacts.rs) accepts it via `--session`. Reuse this pattern for Worktree.

**Remaining Worktree checks** depend on the planned command and are not yet passing product tests.

- Ask either Agent to show, create, rebind, unbind or remove a Worktree. Verify the generated CLI example and invocation use the current Talos Session ID, including after a native fork. Reject a missing ID.
- Verify Desktop login and Docker authorization. The baseline Docker credential returned 401. Phase 1 adds only the private Worktree route.
- Verify a change requested during a Turn reports pending, applies after settlement and uses the new directory for the next edit. No follow-up edit on failure.
- Repeat A → B → A and restart on Kernel, Codex, Claude and Agy. Check relative file writes, conversation facts and the original directory. Direct ACP relocation passed earlier probes. Talos still rejected existing ACP unbind with 409.
- Check missing Worktree recovery and confirmed removal. Unbind must keep the files. Existing Git and permission checks remain in force.
