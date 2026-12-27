# Session Swarm delivery and acceptance

[Design](design.md) · [Owner contract](contracts.md) · [PR #322](https://github.com/apilots/talos/pull/322)

## Implementation

1. Reuse the [Talos Client](../feat-070-talos-client/design.md) binary, Gateway authentication, managed Skills and the shared Kernel and ACP paths. Register one built-in Swarm document for explicit selection.
2. Keep plan creation and validation in `talos-swarm`. Bind owner operations to the selected Computer and persist the plan, revision, member reservations, board and request receipts in the shared Store.
3. After confirmation use existing Harness admissions and recovery. Publish evidence only during settlement. Deny stale or revoked admissions, keep interrupted cleanup retryable and protect private transcripts after cancellation.
4. Expose the owner commands through the SDK, CLI and TUI. Reuse Web workspace navigation beside Subagents. Render the SDK task directly and request board pages on demand.

## Acceptance

Use a disposable worktree with separate HOME, TALOS_HOME, temporary and XDG directories. Never run fixtures against an operator database. Build from the mainline migration sequence. Unpublished draft databases are disposable.

- Run `just gen-app-protocol` and inspect the schema and generated SDK. Check default and disabled Skill discovery, one selection per admitted Kernel or ACP Turn, and ordinary chat without activation.
- Run `just test -p talos-store -p talos-service -p talos-swarm -p talos-cli -p talos-tui -p talos-sdk -E 'test(swarm) | package(talos-swarm)'`. Exercise request replay, stale revisions, source permissions, page boundaries, duplicate settlement, restart, revocation during admission and cancellation retry.
- Run `pnpm --dir talos-app check:repo` and the frontend suite. Verify both languages, provider slash collisions, the menu and empty state, exact-revision review, board navigation and isolation on Session and Computer switches.
- Confirm that a task in a Standard Session can be reviewed, cancelled and replaced with the same member names. Verify that failed or malformed results cannot unblock dependent work.
- Smoke-test an installed `pi-acp` and Pi with isolated agent configuration and a loopback model fixture. Use one disposable database for Session and execution state. Keep the source Session open, confirm a plan, and verify one Skill selection per member, three ordered board posts and no remaining member processes. Clear and delete must reject a source with running private Turns.
