# From Files to Session Artifacts

**feat-069 · Draft · 2026-12-27** · [Baseline ddbf56afc](https://github.com/apilots/talos/commit/ddbf56afc89439b9ab1c2e1f3e294f86b15e5eaa) · [Registry](../REGISTRY.md)

[Talos Client Stage 4](../feat-070-talos-client/stage-4.md) implements
explicit Session publication, listing and File retrieval. Its
[verification record](../feat-070-talos-client/stage-4.md#local-verification-on-2026-12-27)
separates that scope from the UI and capture features below.

## User outcome

An Agent edits source files, creates a local HTML demo and delivers a PDF.
The checkout stays local. The user can preview the demo and choose **Save
to Artifacts** if its type and export policy allow it. Only the deliberately
delivered PDF gets a saved card by default. In a chat without a Project the
same delivery contract applies. Attachments that the user uploads remain
available alongside saved outputs.

A committed revision opens from Web or Desktop after the original changes
or disappears. A live link can expire. The source Computer remains online.

**Proposed decision.** Rename the user-facing Files library to **Artifacts**. Keep Files
as the authorized byte service and attachment API. Store an immutable snapshot
for each delivered revision and index it by Session and generation.
**Publish success is the archive commit.** The owner can list, preview
and download the revision immediately. Publication works with an idle
Session. Ending, failing or cancelling a Turn has no effect on saved
revisions. The owning Computer serves the catalog and preview and stays
online for remote operations.

FEAT-070 Stage 4 delivers the first slice of this proposal. It covers
single-file publication, authorized listing and the existing File read
path. The library redesign, explicit revisions, media rendering and
manual save flow are later product work. See [rollout](verification.md#implementation-order).

| Contract | Questions answered |
| --- | --- |
| [Live ACP results](live-acp.md) | What the three real adapters exposed when writing PNG, PDF and Markdown, and what Files actually saved |
| [Capture](capture.md) | What counts as output, how each producer supplies it, and when Talos may read source bytes |
| [Provider capture](provider-capture.md) | How the built-in `artifacts` Skill and CLI call the public API with Talos or native ACP Session IDs |
| [Persistence](persistence.md) | How capture survives retries, how revisions are published, and what clear, fork and deletion mean |
| [Verification](verification.md) | What must work before rollout, including the Project and non-Project test matrix |

All behavior below is proposed unless marked current. Scope includes ordinary
chat and bound Agent conversations, same-owner access across connected clients,
and both configured storage backends. Offline access, replication, cross-Computer
search, public links, collaborative editing, hosting executable apps and a new
storage backend are outside this change.

## Current behavior and the gap

The review also checked [main at b3d4a9e95](https://github.com/apilots/talos/commit/b3d4a9e95cd0d868714f50048a29c20446afb415).
Service references use the relocated modules from that revision. The same
[non-Project admission check](https://github.com/apilots/talos/blob/b3d4a9e95cd0d868714f50048a29c20446afb415/talos-rs/crates/agent/provider-acp/src/session.rs#L574-L580)
still applies there and at [87849bf72](https://github.com/apilots/talos/blob/87849bf720630c9f46cca19caca028b72789b734/talos-rs/crates/agent/provider-acp/src/session.rs#L574-L580).

- [FileService](../../talos-rs/crates/app/talos-files/src/lib.rs) owns validation,
  authorization, object I/O and recovery. [OpenDAL operators](../../talos-rs/crates/app/talos-files/src/storage.rs)
  support local FS and S3. The [shipped configuration](../../conf/talos.yaml#L766)
  resolves local objects under `$TALOS_HOME/data/files`. Each file retains
  its storage ID and object key when the default backend changes.
- The [Session file filter](../../talos-rs/crates/app/talos-files/src/catalog.rs)
  scans the journal for nested `fileId` fields. A user attachment, a file read
  by a tool and a generated report can all appear. This loses provenance and
  repeats work on every page.
- [ACP foreground completion](../../talos-rs/crates/agent/provider-acp/src/session.rs#L559)
  can import structured additions at the non-Project Workspace root. Kernel
  [Write](../../talos-rs/crates/action/tools/src/tools/write.rs) returns a diff.
  Neither path guarantees delivery of an arbitrary shell-generated file.
- [Preview](https://github.com/apilots/talos/blob/b3d4a9e95cd0d868714f50048a29c20446afb415/talos-rs/crates/orchestration/service/src/file/preview.rs)
  already distinguishes a live `sessionPath` from a registered `file`.
  A live link can change or break after cleanup. A saved snapshot can outlive
  its source. Keep both behaviors explicit.

### Live evidence

[Twenty-one completed Turns](live-acp.md#runs-and-controls) on the baseline
produced 36 valid PNG and PDF files. Automatic registration was **0/18** in
Projects, **0/12** in external temporary directories and **0/6** in unbound
Workspaces. Native Markdown additions registered **0/3** in Projects and
**3/3** in unbound Workspaces. All eight distinct binary samples passed a
separate upload, content and preview read check.

The absence of a file event never triggers a search. Even a complete write
record cannot establish user intent. Use the explicit submission contract
in **FEAT-070, Talos Client** (`spec/feat-070-talos-client/commands.md`)
and the [provider rules](provider-capture.md). Keep the historical results
as the baseline for regression tests.

## Product model

| Concept | Meaning |
| --- | --- |
| File | One registered byte object with its existing owner, scope, MIME, size and file ID |
| Artifact | One logical deliverable created in a Session, independent of its source path |
| Revision | One immutable version of that deliverable, pinned to a ready File |
| Output | One saved revision shown in a Session generation, with an optional verified Turn association |
| Attachment | A File supplied as input. Reusing an Artifact as input preserves its original authorship. |

**Persist an explicit delivery, never an arbitrary write.** The automatic
step begins only after authorized submission. A native Diff, a filename, a
directory, a successful shell command and a final link each confer zero
export authority. A local report can stay local indefinitely. See the
[eligibility matrix](capture.md#eligibility).

```text
User upload ----------------> Files + Session attachment reference
Agent edits or links --------> live preview only
CLI / SDK publish -----------> Gateway -> authorized bytes -> archive commit
User saves reviewed file ---> policy + private snapshot -> user save commit
Committed deliveries --------> FileService / OpenDAL FS or S3 + Artifact index
                               -> authorized preview and download
```

### Ownership

- Service resolves the saved Session and generation, verifies access and
  derives the owner, optional Project and bound Agent. See the
  [domain model](../../docs/architecture/DOMAIN_MODEL.md). A child needs
  its own authorized Session. Record the caller separately from the owner.
- Providers use the same public submission contract. Keep
  [Kernel continuation artifacts](../../talos-rs/crates/agent/kernel/src/artifacts.rs)
  private. Providers never open the product catalog or receive S3 credentials.
- Store owns the publication transaction. FileService validates content,
  allocates IDs and manages object I/O through OpenDAL. Gateway routes to
  the owning Computer. Clients never list buckets or persist preview grants.

## Decisions for maintainer review

The draft uses these defaults throughout the acceptance criteria.

- A delivered file belongs to the verified Session owner as a personal File. The Project
  is provenance. Never copy an existing restricted File into personal scope
  by ID. Check Project ownership. If a separate export restriction is introduced,
  apply it before staging and at commit.
- Clearing or deleting a Session keeps personal deliverables until explicitly
  deleted. Disclose this before confirmation. Revisions consume storage.
- Apply account, Session, Project and File upload permissions. An
  allowed publish proceeds immediately. No additional ACP or Project prompt.
  Stop automatic Workspace Add import for new Turns under this feature.
  Preserve existing Files and historical references.
- Version grouping requires a deliberate revision request. An unrelated output
  with the same name starts a separate history.

## User experience

1. **Artifacts library.** Replace the Files navigation label and page title.
   Keep the existing `/files` route and saved links. Default to **Saved**
   with one latest revision per Artifact. **All files** preserves the complete
   old file list, upload, filters, tags, metadata, deletion and attachment
   picker. Add a Project filter and a separate “No Project” filter.
   Show authorized Project and Session links. Include a Turn link only
   with verified provenance. Existing files with unknown origin stay
   unclassified.
2. **Session.** Add an Artifacts panel to ordinary chat and the bound Agent
   conversation. Reuse [FileLibrary](../../talos-app/web/src/features/files/FileLibrary.tsx)
   and preserve access to inputs. Show saved outputs newest first by
   publication, including those without a Turn. Show name, type, size and
   revision. A verified Turn can also display a pinned message card.
   Keep inline tool images separate.
3. **During generation.** Show upload progress to the submitting client.
   On success show the saved revision immediately. Report a failed upload
   to that caller and keep successful siblings available. Distinguish
   “Open live file” from “Open saved version” and user saves from Agent
   submissions. Ordinary links stay live.
4. **Actions.** Preview, download, choose a version, attach to another compatible
   Turn, request a revision in the original Session and delete a revision with confirmation. Use existing MIME and attachment
   checks for reuse. A previewable file may exceed model input limits.
   TUI displays the pinned name, revision, file ID or failure reason. CLI and SDK
   clients can list results and download the same bytes.
5. **Updates.** Refresh the caller's library and Session on commit.
   Other clients can fetch immediately. Refetch on focus and reconnect.
   Where live invalidation is supported, signal it after publication,
   deletion or a Session change. No terminal Timeline event is required.
   Fetch once per visible history page. Discard stale responses across
   accounts, Computers and generations.

## Public API contract

Use the [API conventions](../../docs/development/API.md) and current selected
Computer routing. Add the following capabilities through Rust types, the Gateway
manifest, HTTP, app-server and browser, Desktop, Rust and embedded SDKs. Keep
`file/*`, `/v1/files`, upload and preview contracts compatible.

| RPC and HTTP | Request and result |
| --- | --- |
| `artifact/publish` · `POST /v1/artifacts` | One [Session target](provider-capture.md#session-targeting), `clientRequestId`, `filename`, optional `title` and `deliveryGroup`, and file bytes. Return the [committed result](#publication-result) synchronously. |
| `artifact/list` · `GET /v1/artifacts` | Optional `sessionId`, `projectId`, `withoutProject`, `cursor` and `limit`. Without a Session, list the owner's latest available revision of each Artifact. With a Session, list all current-generation occurrences in publication order, including Session-only deliveries and deleted placeholders. |

Later product APIs use the same permissions and origin model.

| RPC and HTTP | Request and result |
| --- | --- |
| `artifact/versions` · `GET /v1/artifacts/{artifactId}/versions` | Required `artifactId`, optional `cursor` and `limit`. Return available revisions newest first. A Session version picker must stay within the authorized branch and generation, using optional `sessionId` to restrict membership. |
| `artifact/outputs` · `POST /v1/artifacts/outputs` | Required `sessionId`, `generation` and 1–50 distinct `turnIds` from a visible page. Return only verified Turn occurrences in request order, then publication order. Paginate with `cursor` and `limit`. Reject stale generations. |

`projectId` is an exact, authorized Project filter. `withoutProject: true`
selects originally unbound outputs. These filters are mutually exclusive.
Combined with `sessionId` they intersect with visible occurrences and match
the **producing** Project, including for inherited occurrences. A deleted
Project is unavailable for filtering and never becomes “No Project”.
Validate Project access even when the query also supplies a Session. Apply
the filter before pagination and include it in cursors and client cache keys.

Advertise `ServerCapabilities.sessionArtifacts` on the selected Computer. Default
to false when absent. This capability covers publish and list. Advertise
later actions separately as they ship. Register these methods with the
same owner selection as Files. A Session request follows the saved binding. An unscoped library
request uses the selected Computer. Do not retry against a different Computer.

The public write method accepts file bytes. Never open an arbitrary server
path supplied by a client. [Provider integration](provider-capture.md)
defines the shared SDK call and native Session resolution. Use a plain
text title of up to 160 characters. A delivery group is an opaque label
for an optional relationship. Each file has its own request ID and commit.

For post-Turn saves use the [two-step user save](capture.md#user-save)
with explicit authenticated confirmation. A final link is only a live
reference. No new typed expected-file list is needed.

Stage 4 creates a new Artifact at revision 1 per new publication.
A future [revision request](persistence.md#identity-and-versions) must
identify the chosen Artifact and base revision explicitly. The original
Turn, filename and delivery group cannot select a revision target.

Paged responses use `{data, nextCursor}`. Default 50 rows, maximum 100.
Use opaque cursors bound to owner, Computer, filters, generation when applicable
and stable sort keys. Use a first-page commit high-water mark for latest-version
selection. Exclude later publications from later pages and skip revoked files.
Newest means descending publication sequence with a stable ID tie-breaker.
Session lists use the same publication order and high-water mark.
Use the current Session history generation from the authorized history
response or cursor for batch requests. Expose it additively if needed.

### Source and occurrence

Every output has a server-derived [origin](persistence.md#provenance).
Use one typed `ArtifactOrigin` in list, versions and batch responses.
It includes `projectId` (nullable), `sessionId`, `generation` and nullable
`turnId`, `agentId`, `toolCallId` and `workId`. Session publication has
no Turn or tool attribution. Keep the selected Computer in the routing
context. Never trust a Computer ID in submitted metadata.

- Saved rows carry `status: "saved"`, `artifactId`, `revision`, `file`
  (existing `FileInfo`), `producer`, `createdAt`, `origin`, `projectState`
  and nullable `occurrence`. Session rows include
  `occurrence: {sessionId, generation, turnId}` for the displayed Session.
  The Turn is nullable. Global library rows have `occurrence: null`.
- Return `projectState` as `linked`, `none` or `unavailable`. Return a Project
  ID only for a visible Project. Hide the origin Session, generation, Turn,
  Agent and call fields together when history access is lost. Hide an
  independently inaccessible Agent or call ID as well. Allow a linked Project
  to remain visible after Session deletion. The Store retains immutable IDs.
- For saved Markdown include `media: [{name, fileId}]` for accessible pinned
  dependencies, otherwise an empty list. Include nullable `notice` with
  `revisionConflict` for an independent copy after a stale commit.
- A deleted placeholder carries `status: "deleted"` and its authorized
  origin, Project state and occurrence without a File locator.
  IDs are strings and timestamps are Unix seconds.

### Publication result

Return a final result only after the [archive commit](persistence.md#commit-protocol).
Use the canonical Talos Session ID even for native targets.

```json
{"status":"published","clientRequestId":"req_72","sessionId":"s7","artifactId":"art_5","revision":1,"fileId":"file9"}
```

The operation returns `published`. The corresponding list row is already
`saved`. There is no pending success, receipt lookup or Turn summary.
A failed write returns an operation error. An uncertain transport outcome
is resolved by retrying the same request. Each call stands alone even
when multiple files share a delivery group.

Authorize Session history before querying by Session. Apply owner and
ready-file checks to every file join. Unknown and inaccessible IDs have
indistinguishable responses. The public upload accepts bytes only.
Use the existing `file/delete` for deleting bytes, with the
[lifecycle rules](persistence.md#lifecycle) applied to every caller.

### Preview and historical compatibility

Carry the returned media bindings in the preview window for that revision.
After restoring a window, re-resolve the exact revision through the version
list before rendering dependencies. Keep generic File windows independent.
Open each saved revision through [FilePreview](../../talos-app/web/src/features/files/components/FilePreview.tsx)
using `{kind: "file", fileId}` on the source Computer. Renew prepare/read/close
grants as needed. Retain existing range limits, document conversion, isolated
preview origins and safe download fallback. [Live path references](../../talos-app/web/src/shared/lib/open-resource.ts)
continue using `sessionPath`. A missing saved file must never fall back to a
same-named local path.

Use the indexed occurrence for message cards. Existing `Image`, tool JSON,
`talos-file://` links and [ArtifactRef](../../talos-rs/crates/common/types/src/talos.rs#L412)
remain readable. An old unverified `artifact_id` does not grant file access.
Avoid adding a second synthetic assistant message or replaying capture on history
load. Existing Files stay available even when a historical output has no
provable delivery record.
