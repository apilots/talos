# Stage 4 · Publish and read Session Artifacts

**Verified locally · 2026-12-27** · [Talos Client](design.md) · [Session Artifacts](../feat-069-session-artifacts/design.md) · [Starting point after Stages 1–3](https://github.com/apilots/talos/commit/a8ee81fd0)

## Outcome

An Agent or user explicitly selects a local PDF, PNG or other allowed
file. One successful `talos artifacts publish` saves one immutable revision
to a writable Session. A second client signed in as the owner can open
it immediately, including while the Agent is still working. Removing the
source, switching Turns or cancelling the conversation's current Turn
leaves the saved bytes intact. The source Computer stays online.

Use the same flow for Projects, worktrees and non-Project Sessions.
Keep workspace edits, local demos and intermediate files local. Preserve
ordinary attachment uploads and live preview. This stage changes no
TUI, Exec, Goal, Loop or automation lifecycle.

## Integration decisions after review

- Use `ServerCapabilities.sessionArtifacts` in initialization and product
  capabilities. Treat a missing flag as false. Use the owning host's
  support flag to suppress the old Workspace Add sweep. Return the full
  [list row](../feat-069-session-artifacts/design.md#source-and-occurrence)
  with empty media and null notice until their producers ship.
- Apply the upload ceiling to explicit File downloads. Keep the smaller
  Turn allowance on input attachments only. HTTP clients use direct
  multipart and File content routes. The SDK decodes the existing JSON
  envelope for downloads. Rebuild an explicit user request from
  bounded bytes for a permitted auth retry. Classify artifact transfers
  in the File relay lane. The private system path stays local.
- Use the persisted management host ID as the Server replay namespace.
  Route system submissions through a dedicated private principal before
  Computer selection. Never forward a system credential. Controlled
  callers use the launching profile's locked public TLS registration.
  Stage 5 must verify that registration is accessible for each supported
  sandbox and custom profile before advertising availability.
- Check owner, writable Session, valid root for a child, Project ownership
  and FileService upload rules. No separate Project export policy exists
  today. Resolve Workspace namespace separately from owner. Read the
  generation from the product Session even without a journal binding.
- Use one SQLite transaction on the owning database for visibility.
  Keep the upload lock through commit. Upgrade isolated startup and shared
  schema checks together. Preserve origin IDs across Session deletion.

## Delivery order

Implement the following steps in order. Keep `sessionArtifacts` disabled
until the owning host supports the complete write and read path. The
[public contract](../feat-069-session-artifacts/design.md#public-api-contract)
and [CLI contract](commands.md#artifact-publication) are shared by all hosts.

### 4.1 Define the operations

- [x] Define the typed Session target, publish metadata, final result,
  list filters, paged response and nullable provenance in common types.
  Register `artifact/publish` and `artifact/list` once in the
  [manifest](../../talos-rs/crates/gateway/app-protocol/src/manifest.rs).
  Follow the existing File transport classifications. Regenerate the
  protocol using the repository generator.
- [x] Fix one success boundary across adapters. Return `published` with
  `clientRequestId`, canonical `sessionId`, `artifactId`, `revision` and
  `fileId` only after commit. A fresh publication creates revision 1.
  The owner can retrieve that exact revision with `artifact/list`.

### 4.2 Persist one publication

- [x] Add the [catalog and indexes](../feat-069-session-artifacts/persistence.md#catalog)
  with the next immutable migration. Align upgrade guards, isolated
  initialization and shared joins. Preserve historical File IDs and scopes.
- [x] Reuse [FileService](../../talos-rs/crates/app/talos-files/src/upload.rs)
  validation, upload locks and OpenDAL FS or S3. Keep the upload private
  through writer close. Commit File readiness, revision, Session membership,
  publication sequence and replay result in one short Store transaction.
  Follow the [recovery rules](../feat-069-session-artifacts/persistence.md#interrupted-publication).
- [x] Implement owner, Session and Project queries, stable pagination,
  existing `file/list` compatibility and delete/clear retention. Preserve
  original Session-only membership on fork. Integrate with existing
  File cleanup and guard committed objects against retry cleanup.

### 4.3 Authorize and resolve the Session

- [x] Implement [resolution](execution.md#server-side-resolution) in
  Service. Require exactly one Talos ID or exact native ACP binding.
  Index current [durable bindings](../../talos-rs/crates/orchestration/store/src/execution/native_bindings.rs)
  including previously saved idle Sessions. Use the provider decoder
  and synchronize updates with replacement, clear, fork and deletion.
- [x] Derive owner, generation, nullable Project and bound Agent from
  persisted data. Recheck policy and binding at commit. Keep `turnId`
  null. No turn lookup, Steer request, timeline append or settlement hook.
- [x] Resolve [retries](execution.md#publication-and-replay) before fresh
  native lookup. Authenticate again, compare the original reference,
  metadata and digest, and return the same authorized IDs on replay.
  Scope by caller, Computer and request ID. Keep one winner under concurrency.

### 4.4 Connect the Gateway and clients

- [x] Extend the [local TLS router](../../talos-rs/crates/gateway/http/src/server/app_request.rs#L21)
  with the [three required method and path pairs](gateway.md#local-default).
  Reuse [bounded multipart handling](../../talos-rs/crates/gateway/http/src/server/files.rs).
  Validate metadata first and the complete single-file envelope before
  committing. Bound decoded bytes on RPC and embedded paths as well.
- [x] Generate one [system token](authentication.md#server-and-harness-contract)
  per Server lifetime. Extend [SDK selection](../../talos-rs/crates/gateway/sdk/src/connection.rs)
  for private Server publication only. Authenticate before user bootstrap
  or forwarding. Keep system actor and saved owner distinct. Use fresh
  credentials after restart. Exercise this with a controlled caller here.
  Production harness injection belongs to Stage 5.
- [x] Implement the Rust SDK, embedded client, app-server and both
  TypeScript clients. Keep one domain implementation for multipart HTTP,
  RPC `request` plus `dataBase64` and embedded bytes. Reuse user-authorized
  `file/content` and `file/preview/*`. Keep public and explicit URL calls
  on user credentials.
- [x] Add publish, list and download to [talos-cli](../../talos-rs/apps/cli/src/lib.rs).
  Read one bounded local file, preserve the request ID across retries and
  print the final JSON result. Download to a new file. Keep the SDK as
  the sole Gateway client and `talos` as the sole installed executable.

### 4.5 Verify and enable

- [x] With the capability on, disable the [legacy ACP Workspace Add import](../feat-069-session-artifacts/capture.md#eligibility)
  for new work. Keep attachment and inline media handling intact. Verify
  explicit publication across both Project modes.
- [x] Run the [immediate archive scenario](../feat-069-session-artifacts/verification.md#immediate-archive-scenario)
  on isolated local FS and S3 storage. Capture the following evidence
  before advertising support.

| Check | Evidence |
| --- | --- |
| Timing | Publish to an idle Session and during an open Turn. A second authenticated client lists and previews the exact bytes before Turn completion and downloads them again after cancellation. |
| Provenance | The same basename from a Project worktree and an unbound Session yields distinct records with correct Session, generation and Project or NULL. Native and Talos targeting resolve to the intended Session. |
| Identity | Compare personal Home, explicit user and trusted Server calls. Exercise two owners, two Servers, credential rotation and current authorization on replay. Verify actor and owner independently. |
| Recovery | Concurrent retries, lost response, restart and interrupted storage writes converge on one committed revision per successful request. Account for every private object. |
| Compatibility | Compare HTTP, app-server and embedded SDK results. Verify existing uploads, preview, user downloads and preserved revisions after source cleanup. |

Use disposable homes and [repository checks](../../docs/development/DEVELOPMENT.md).
Run `just gen-app-protocol`, `just test -p <package>` for each affected
Rust package and `pnpm --dir talos-app check:repo`, plus affected SDK and
CLI end-to-end suites. Record verified transports, storage backends and
any untested configurations separately. Keep credentials out of evidence.

### Local verification on 2026-12-27

The following runs used disposable homes and the binaries built from
this worktree. The initial CLI run exercised an explicit loopback Gateway with
authentication disabled and seeded Session records. The shared Server
principal and user authentication were tested separately.

- OpenDAL FS and S3rver on loopback both passed. The CLI published
  same-name PDFs of 2,100,016 bytes to a Project Session by ACP ID
  and an unbound Session by Talos ID. Replaying each request returned
  the original IDs. The library contained just those two revisions.
  After removing the sources and restarting Server, downloads matched
  byte for byte. A separate app-server process read the library and
  published and retrieved a PNG payload via stdio. An embedded Rust
  SDK client opened each profile, listed those same revisions, published
  another PNG and downloaded its bytes.
- In a separate run the Server process was killed during a private upload.
  After restart, three CLI processes retried the same key concurrently.
  Each backend yielded one ready File and one revision with matching bytes.
- Service and HTTP fixtures exercised pre-Turn publication, a running
  Turn, two owners, a private Server credential, File preview and deletion.
  The FileService fixture also replayed a committed publication after
  replacing the native binding and reopening storage.

- A second run on each backend used the [multi-Computer fixture](../../talos-e2e/scripts/multi_computer/fixture.py),
  two Servers with different owners, signed-in disposable Homes and
  Connections over WSS. One Session used a Project worktree and one
  had no Project. Each published before the first Turn, while running,
  while waiting for input and after completion. A second authenticated
  client listed and previewed the bytes immediately. Replaying through
  an explicit Gateway with a user token returned the same revision.
- Interrupting a Turn and deleting the source left both CLI and relayed
  downloads byte-identical. Retrying after Server restart preserved
  the revision. Desktop personal mode also published and listed through
  its local Home. The HTTP fixture rotated the private Server credential
  and replayed an existing request with the new credential.

The runs used a local Cloud authentication fixture, a controlled model
stream and S3rver for S3 compatibility. Production Cloud, managed S3
and live harness launches were outside these checks. Stage 6 covers the
real harnesses.

## Later work

Stage 5 delivers the built-in [Artifacts Skill](commands.md#talos-skill)
through the existing Skill lifecycle, with an activation-scoped Session
example and shared launch environment. Stage 6 validates Kernel, Claude Code, Codex and Agy
in the [real sandbox matrix](verification.md#live-provider-gate).
The larger Artifacts rollout owns library navigation, manual saves,
explicit version selection, linked media and verified Turn cards.
No directory watcher, output-directory convention, MCP integration,
offline replication or Agent Work changes are required.
