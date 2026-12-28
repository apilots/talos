# Delivery and acceptance

[Design](design.md) · [Capture](capture.md) · [Persistence](persistence.md)

## Implementation order

| Milestone | Deliverable | Exit criteria |
| --- | --- | --- |
| FEAT-070 Stage 4 | Session publication, FileService commit, authorized list, preview and download | Run the immediate archive scenario below across Project and non-Project Sessions. Cover the core portions of A1–A8 and A14. |
| FEAT-070 Stages 5–6 | Built-in `artifacts` Skill, launch context, real harness and sandbox checks | A11–A12 and provider evidence on each supported configuration |
| [Library rollout](library.md) | Artifacts library, Session overview, details and shared preview | A9–A10 for shipped features in Web and Desktop. Revision selection is deferred. |
| Later Artifacts features | Manual save, verified generators, version selection, media dependencies and Turn cards | Complete A2–A8, A13 and A14 for these extensions |

Gate publish and list together. Keep a single FileService and one preview
stack. Existing File reads and uploads remain available throughout.

## Immediate archive scenario

1. Publish a chosen PNG or PDF to a persisted Session before its first
   Turn, while running, while waiting and after completion. Use distinct
   request IDs. Repeat for a worktree and a non-Project Workspace.
2. On each `published` response immediately query the owner library and
   Session from a second authenticated client. Open the returned `fileId`
   and compare bytes. For the running case keep the Turn open through
   the read. Confirm the same result after cancellation or failure.
3. Replay an identical request after losing the response and restarting
   the host with fresh credentials. Verify one revision, one object and
   the same IDs. Verify publication order across changes of Turn.
4. Check owner, canonical Session, current generation and Project ID or
   NULL. Public uploads have `turnId: null`. Preserve ordinary attachment
   handling. Check the original source and a separate downloaded copy.

## Release scenario

Run all combinations of the following dimensions against disposable homes.

| Dimension | Required coverage |
| --- | --- |
| Working directory | Project root, bound worktree, non-Project default Workspace, non-Project explicit directory |
| Producer | Kernel and supported ACP profiles with an explicit Talos or native ACP Session ID |
| Object backend | Default local FS and a live isolated S3-compatible test bucket or prefix |
| Viewer | Web and Desktop authenticated as the same owner on the same reachable Computer |

1. Upload one input, edit a source file and generate a local demo, a chart,
   a Markdown report linking it and an unrelated PDF. Without explicit
   submission there must be no disk imports, revisions or failure rows.
   Check object writes and the Files catalog as well as the UI.
2. Publish only chart.png and report.md with the public API. Use an
   explicit delivery group (`--group chart-report`) for both files. Verify correct
   Project ID or NULL, Session, generation and nullable Turn. No second confirmation
   for permitted uploads. No copies of the input, helper, demo or PDF.
3. Remove original files, restart the owning runtime, expire preview grants
   and reopen committed outputs on both clients. Verify original downloads
   and media bytes. A removed live-only link must be unavailable.
4. Request an explicit revision. Confirm the old card still opens its exact
   version. Repeat an attachment reference and verify no duplicate output.
5. Save an eligible live file after Turn completion. Confirm the digest and
   destination, retry the same request and check one `userSave` occurrence.
   No Agent attribution, modified terminal event, duplicate body or changed
   result in an earlier fork. Race access revocation and clear before commit.

## Provider evidence

Reproduce the [original matrix](live-acp.md#runs-and-controls) with each
real provider, recording CLI availability, Skill source, launch mode,
approval, published IDs and actual backend activity separately. Existing results
are baseline observations only. Never certify a native launcher from a mock.

| Case | Expected result with the feature enabled |
| --- | --- |
| Native Project and non-Project Markdown Add | Diff in both. No automatic import in either. Previously saved attachments still work. |
| Named or silent script writes inside Project, unbound Workspace and external temp | Zero imports. Relative paths, absolute paths and file URIs remain ordinary links where permitted. |
| Agy writes a helper, runs it and reads both outputs | No inferred publication. A read or helper call cannot become the producer. |
| Session publication during generation | Read the published revision from another client before Turn completion. Verify the same result after a change of Turn and exact replay after native replacement. |
| Verified command hands off an image before authorized temp cleanup | The archived bytes survive removal of the source. |
| Explicit Talos and ACP native IDs | Resolve on the server to the same authorized target. Reject collisions, missing mappings and user-token writes across owners. Allow the shared system caller across eligible owners on its issuing Server only. |
| Sandbox and host | Verify the injected Gateway URL on all harnesses and the system token on Server only. Exercise ordinary approval and denial. Only a committed submission returns saved IDs. |
| Shared ACP process and two Sessions | Verify the explicit target for each publish. Missing targets fail before upload even if stale IDs exist in the environment. |
| Ordinary idle Session | Submit by Talos ID or an existing exact native binding and verify immediate access. |
| Foreground update queue overflows or a Turn ends | Query committed publications independently of timeline delivery. |

## Additional gates

| ID | Scenario and assertion |
| --- | --- |
| A1 | **Upgrade.** Fresh home and existing version 1 home converge. Reopening is idempotent. Shared join does no migration. Existing File bytes, IDs, scopes, tags and history survive. Unknown schemas fail before writes. |
| A2 | **Provenance.** Read images, uploads, arbitrary JSON, Markdown paths, external URIs, rejected approvals, replay and background work create zero generated outputs. Downloads use the existing File ID. Trusted generators can reuse an authorized ready File. Verify legacy Add import stays disabled for feature-enabled Turns. |
| A3 | **Isolation.** Run two Sessions concurrently in one checkout and a child Turn. Pause one for approval. Verify independent Session targets, revisions and attribution. Attempt symlink, hard link, traversal, FIFO, swapped directory and concurrent overwrite. No unintended file is read, uploaded or removed. |
| A4 | **Bounds.** Exercise exact limits and one byte over, MIME mismatch, HTML disabled, invalid name, oversized metadata, duplicate requests and a failing sibling. Verify bounded diagnostics and successful siblings. Test real S3 range reads, interrupted upload and deletion, then switch defaults and reopen old files. |
| A5 | **Recovery.** Inject a process stop before upload, during streaming, after object close, during archive commit and after commit before notification. Check waiting, cancel, failed Turn, duplicate completion and resume. No ghost cards, duplicated revisions, visible pending files or deletion of referenced Files. |
| A6 | **Lifecycle.** Recheck clear versus delete, verified fork prefix membership and idempotent fork retry, independent revision branches, stale base, Project deletion rules and explicit file deletion from an old client. Deleting an image breaks only that dependency and never substitutes another file. |
| A7 | **Authorization.** Deny another account on the same Computer, forged artifact and file IDs, mismatched Session, stale generation, cursor reuse under different filters and cross-Computer confusion. Check read, delete, preview, dependencies and attachment reuse. No paths, credentials or object keys in new responses. |
| A8 | **Compatibility and scale.** Generated schemas, transport parity, legacy client uploads and live path preview still work. For a long history prove Artifact queries use indexes without journal scans, one batched query per history page, stable pagination during publication and bounded memory. |
| A9 | **UI.** Check ALL by default, direct user Attachments and published Artifacts in both the library and the Session panel. Verify a reused publication can be sent as an attachment. Empty, loading, partial failure, unavailable dependency, deleted and paginated states. Verify reconnect, account switch, revision selection, keyboard navigation, mobile-width layouts, dark and light themes, localized copy and the existing Files route. |
| A10 | **End to end.** Complete the release scenario, including original checksums and media identity. A mocked S3 operator constructor alone is insufficient. |
| A11 | **Artifacts Skill.** One built-in resource shared across harnesses. Verify independent on-demand activation, native discovery or a single fallback, and idle behavior during ordinary edits. An ID alone never authorizes upload. |
| A12 | **Adapters.** Run the provider evidence suite. Verify the `talos-cli` library through `talos` with no second runtime or interactive login. |
| A13 | **Manual saving.** Validate live preview scope, snapshot digest, single-use confirmation, expired previews, backend changes, denial, late saves, retry after lost response and cursor stability. |
| A14 | **Associations.** On one Computer create p1, p2 and unbound outputs with identical names. Filter by Project, no Project, Session and intersection. Verify a worktree retains p1. Session-only outputs stay with their source on fork. For a verified Turn only the display occurrence changes. Clear hides prior history, deleting p1 never reclassifies it as unbound and cross-owner cursors fail. |

## Validation workflow for implementation

Use a separate `TALOS_HOME`. Follow [development checks](../../docs/development/DEVELOPMENT.md)
and [end-to-end guidance](../../talos-e2e/README.md). Extend the existing
[ACP file tests](../../talos-rs/crates/agent/provider-acp/src/files_tests.rs),
[backend tests](../../talos-rs/crates/app/talos-files/src/storage_tests.rs),
[HTTP file tests](../../talos-rs/crates/gateway/http/src/server/tests/files.rs)
and [preview fixtures](../../talos-e2e/fixtures/resource-preview/README.md).
Run each affected package through Nextest, including the packages below.

```sh
just test -p talos-store
just test -p talos-upgrade
just test -p talos-files
just test -p talos-tools
just test -p talos-agent-provider-acp
just test -p talos-service
just gen-app-protocol
just test -p talos-app-protocol
just test -p talos-gateway-http
pnpm --dir talos-app check:repo
```

Run affected SDK, sandbox, UI and E2E suites alongside these checks. Record
tested provider versions, backend, fixture hashes, latency, peak staging usage
and cleanup results. Keep evidence under ignored `output/`. Separate unavailable
live-provider or backend checks from verified results.
