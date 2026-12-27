# Delivery and acceptance

[Design](design.md) · [Commands and state](contracts.md) · [Acceptance source](https://github.com/apilots/talos/issues/279)

Each stage is independently reviewable. Keep unavailable actions hidden and preserve ordinary chat. A stage exits only after its checks pass.

| Stage | Entry gate |
| --- | --- |
| 1 | #366 single CLI and #367 shared Harness are on main. [Talos Client](../feat-070-talos-client/design.md) stages 1–3 alone lack launching Gateway discovery and sandbox delivery. Supply verified host routing at Kernel and ACP launch before testing role calls |
| 2 | Demonstrated isolated role channel on each eligible host and Provider |
| 3 | [Shared Skill discovery and ACP delivery](../feat-070-talos-client/commands.md#system-skill-resources) available for supported adapters |
| 4 | Private member root isolation and Workspace bindings from stage 2. Only the optional Personal Agent route requires [#295](../feat-067-agent-work/design.md) authorization, Work admission, attributed delivery and one-shot returns |
| 5 | Verified SDK projections, admission, recovery and scoped controls |

## Integration order

1. [Talos Client #368](https://github.com/apilots/talos/pull/368) landed first. [Swarm #322](https://github.com/apilots/talos/pull/322) builds on its shared CLI and adds `0003_swarm.sql` after `0002_session_artifacts.sql`. Verify the full migration ledger, upgrade from the artifact schema, CLI routing and denial of artifact credentials on Swarm calls. Discard unpublished development databases that skipped the artifact migration.
2. Enable the [Swarm Skill](../../talos-rs/crates/action/skills/builtins/swarm/SKILL.md) and Session entry only after FEAT-070 stage 5 supplies shared resource registration and on-demand delivery. Core persistence and controls can ship independently. Verify both Kernel and ACP delivery through the shared catalog.
3. Keep [Agent Work #295](../feat-067-agent-work/design.md) independent. Only future Personal Agent delegation needs its admission and authorization. Recheck Primary and Work exclusions when those Session kinds become available.

## Session activation and serial dispatch checkpoint

- Register only the Swarm document in FEAT-070’s shared portable list after stage 5 lands. Exercise selection through PluginManager, Kernel and ACP. Verify zero deliveries in surrounding ordinary Turns and one in a selected Turn.
- Verify the Web menu next to Subagents, the empty form, slash collision handling, CLI and TUI review, cancellation, retry and stale revision checks. The owner adapter exposes only the implemented overview, board and member views.
- Check isolated file binding, per-source serialization, duplicate admission, dependency ordering, interruption, missing wakes, terminal result validation and private recovery. Repeat against the merged main before updating #322.
- Keep parallel worktrees, cross-provider assignment, automatic role sockets, quota handling, enforced verifier isolation and a single final report in the source timeline on the remaining acceptance list below.

## 0 · UI and spec baseline

- Replace the Worker-era design and remove the old backend, SQL migrations, generated protocol, SDK extensions, Rust command handlers and prompt-based dispatch from the PR diff. Retain the Web views used by Desktop and the browser. Rebuild terminal commands against the shared CLI in stage 3.
- Adapt the views to a typed, injectable source. The owner adapter binds only when the source is eligible. Tests cover both languages, menu, tabs, board paging, graph, member inspection, approvals, reuse and confirmation without a second Turn. Restore a persisted Swarm workspace with no adapter and verify that no blank tab or action appears.
- Run `python3 scripts/check_spec_registry.py`, `pnpm --dir talos-app check:repo`, Web type checking, lint and `pnpm --dir talos-app/web test Swarm`. The diff against main must contain no Rust, generated bindings or migrations.

## 1 · Prove the shared execution boundary

- Prototype one read and attributed write with the installed binary, controlled Kernel and dedicated ACP processes. Test Server and local Desktop/TUI. Deny pooled ACP dispatch, cross-Session access, stale grants, explicit role endpoint overrides and credential fallback. Exercise denied loopback, missing host and unavailable sandbox isolation.
- Reject system tokens on Swarm and role credentials on artifact publication and management commands. Verify agent attempts to confirm, cancel, message or read the user's Home login fail even when the agent launches a fresh CLI.
- Agree on eligible Standard Session targets, concurrency and budget defaults, workspace isolation, replacement policy and verifier independence with the maintainer before enabling fan-out. Four in the retained form is a draft suggestion. Keep the verifier independent of all authors. No fixed ratio.

### Controlled exercise

Run `just test -p talos-tui --test swarm_role` in a disposable environment. Use separate HOME, TALOS_HOME, XDG directories and TMPDIR outside any Git checkout. Keep operator credentials out of the environment. The hidden board commands use the ordinary binary and SDK. The host authenticates the direct Kernel CLI process on a one-use socket. `TALOS_SWARM_SOCKET` only locates the listener.

On macOS with Homebrew Pi and pi-acp installed under `/opt/homebrew`, run `just test -p talos-tui --features acp-pi --test swarm_role --run-ignored all`. The [dedicated host](../../talos-rs/crates/app/talos-base/src/swarm_pi.rs) launches a fresh Seatbelt-confined adapter with private directories and one host-selected loopback model port. It checks authority before launch, before sending the prompt and before accepting the result. The Gateway verifies the CLI executable, UID and ancestry under the unreaped adapter on each connection. The [integration test](../../talos-rs/apps/tui/tests/swarm_role/acp.rs) scripts only the model. Installed Pi executes the post and read, then the test reopens SQLite and verifies the receipt.

Production activation remains disabled. Qualify Server and embedded host admission, Skill delivery, adapter versions, detached subprocess cleanup and sandbox isolation per platform before dispatch. The fixture provisions a private root from a confirmed plan. The host supplies the admitted Turn. Checkout access and remote model credentials are outside this exercise.

## 2 · Persist and expose the product contract

- The [Service](../../talos-rs/crates/orchestration/service/src/swarm.rs) and [Store](../../talos-rs/crates/orchestration/store/src/execution/swarm.rs) now persist task ownership, member bindings, revisions, posts and retries. The [owner controls](contracts.md#implemented-controls) cover plan review, board paging and cancellation. Complete task creation from a Session, roster changes, visibility on restored links, deletion and remaining command receipts.
- Private roots and their descendants are isolated from ordinary Session APIs. Complete [execution bindings](contracts.md#execution-bindings) with archival and checked Workspace placement. Verify exclusion from ordinary counts, paging, direct access, summaries and Dream Memory. Test stale checkout and discard after a changed snapshot.
- Race confirmation of plan 1 against a committed plan 2. Require zero dispatches from stale confirmation. Test edit, reject, replacement, rename, task deletion and receipt replay after revocation without disclosing content.
- Extend the typed Gateway manifest, SDK methods and schema fixtures as operations become available. Run `just gen-app-protocol`. Check pagination, conflicting writes, duplicate submissions after lost responses, revoked access, new objective revision and missing usage. Verify direct and relayed calls return the same authorized view.
- Run `just test -p talos-store` and `just test -p talos-service` plus the new rules and affected Gateway package suites. Verify installation and upgrade from supported releases.

## 3 · One CLI and one workflow Skill

- Add the [Gateway command family](contracts.md) to `apps/cli`, retain `apps/tui` as binary owner and reuse a running Gateway. Test local JSON stdin, separate remote payload files and token stdin, stable request IDs, receipts and actionable errors. Wire the TUI slash entry, board rendering and controls to the shared operations. No duplicate terminal coordinator prompt.
- Register one workflow document through PluginManager and talos-skills. Use their catalog, state, prompt budget and selection tests. Verify independent enablement, disabled and shadowed copies, native discovery versus one-time delivery and the separate role check. Prove a nested CLI acquires no Home lease, starts no runtime, leaves the host alive and cannot bypass confirmation. Run `just test -p talos-cli` and the TUI and adapter suites.
- Test TUI raw Enter on collision, explicit Talos versus native dispatch, empty objective and cancellation. Ensure Exec input, quoted history, model output and another Skill never activate Talos Swarm.
- Verify one persisted preview, no member before confirmation and one reservation per assignment after duplicate confirmation or a disconnected client. Do not require a model call for the bounded preview.

## 4 · Dispatch, settle and recover

- Integrate assignment bindings with the authorized runtime path. Use checked independent targets for mixed Providers, scoped child control only for live subtask calls and #295 for eligible Personal Agent routes. Verify one automatic admission per ready reservation after planning ends. On the optional route, moving a Team member blocks further delivery and board writes, including after a move back. Check that Swarm grants no peer or private Work access.
- Test both Kernel coordinating ACP and ACP coordinating Kernel. Compare board receipts and source results. Cover waiting for input, busy coordinator, concurrent posts during consumption, restart after admission, lost completion wake, duplicate terminal, stale generation, quota pause, explicit resume and budget exhaustion. Require one eligible return and one final report per revision.
- Exercise overlapping edits, failed placement, stale checkout, cancellation with cleanup outstanding, unlanded removal and replacement. Verify serialized fallback. Inject a defect, request a fix and reverify the integrated revision. Reject author verification and invalidate approval after a later commit. Run the affected Harness, Service, Store and workspace tests through `just test -p`.

## 5 · Connect clients and release evidence

- Before binding [SwarmSource](../../talos-app/web/src/features/swarm/source.ts), expose both revisions on summaries and posts, dependencies, stable member and assignment IDs, per-assignment cancellation and authoritative completion and report fields. Poll through planning and cancelling with localized labels and tones. Reuse one request ID per action across retries. Test stale displayed revisions and renamed members.
- Bind only eligible Sessions. Repeat TUI collision cases on Web and exercise all clients on one task. Verify milestone notices, scoped cache invalidation and approval links to live actions only. Hide unsupported transcripts and restrict model choices to the member's Provider and Agent. Reject cross-Provider changes in Service.
- With 150 posts, completion at sequence 5 must remain visible in the overview and composer. Never promote arbitrary evidence to a report. Label partial graph ranges until earlier pages load.
- Run the complete frontend checks, then use a running product for narrow and wide screenshots in light and dark themes. Verify keyboard navigation, reconnect, account and Computer changes, private messages and exact approval routing.
- Run deterministic multi-package E2E with parallel traces, a dependency, blocked writes, a stall notice, explicit model change, quota pause, cancellation and independent review. Record checks, failures, skipped work and usage. Test each claimed real adapter under normal permissions before advertising support. Keep unsupported cases visible in the acceptance report. No merge or deployment is part of acceptance.
