# Publication, recovery and retention

[Design](design.md) · [Capture](capture.md) · [Verification](verification.md)

## Catalog

Use the owning Computer's existing SQLite database. Add the following logical
records. Keep File metadata, object coordinates and body lifecycle in the
[existing tables](../../conf/migrations/sqlite/0001_init.sql#L361).
Use opaque IDs and integer Unix-second timestamps. Each relationship must
validate owner equality, including copied history and image dependencies.

| Record | Identity and constraints |
| --- | --- |
| `artifacts` | `artifact_id`, `owner_user_id`, immutable creating Session, generation and nullable source Project ID, display name, next revision number. Project provenance carries no access grant or cascade. |
| `artifact_revisions` | Unique `(artifact_id, revision)` and unique `file_id`. Store the immutable producing origin for this revision, producer, creation time, monotonic publication sequence and deletion marker. Keep the logical file ID after object deletion for a tombstone. |
| `artifact_outputs` | Session membership unique by owner, Session, generation and revision identity (`artifact_id`, `revision`). Store publication sequence and nullable display Turn ID. Index by owner, Session, generation and descending sequence. |
| `artifact_publications` | Unique authenticated scope, Computer and `clientRequestId`. Pin the original target, resolved owner, Session, generation, native binding identity when applicable, actor, metadata, private File ID, attempt state, digest and final result. Keep a tombstone after deletion. |

These four records and the existing File catalog cover publication.
Native targeting also needs an index on the existing binding store.
Use its Workspace namespace for matching and the Session owner for access.
Use one SQLite connection per transaction even when the File and execution
services have separate pools on the same database. The optional UI features add `artifact_media` for pinned report
images and `artifact_save_intents` for expiring user-confirmed snapshots.
Keep saved File IDs as historical references after physical deletion.
Every reference is checked on the owning Computer. Multiple trusted
callbacks for the same ready File reuse one occurrence. A subsequent
attachment reference never adds a revision.

Index available revisions by owner and publication sequence for library paging
and by Artifact and descending revision for history. Use indexed queries for
both Session and batched Turn reads. Avoid parsing event JSON on the new read
path. Keep `file/list(sessionId)` compatible by unioning saved artifact file IDs
with existing historical references before applying the original filters and
pagination. Preserve old attachment selection.

## Provenance

Bind the [persisted Session](../../talos-rs/crates/orchestration/store/src/session/types.rs)
and its current history generation on the owning Computer. An existing
Session with no execution history uses the Store's initial generation
(0). Do not create a Turn to obtain one. Recheck the snapshot at commit.

| Persisted field | Rule |
| --- | --- |
| `owner_user_id` | Required saved account, independent of the authenticated actor. Scope all data access by owner and Computer. |
| `project_id` | Snapshot the saved Session's Project, including worktrees. SQL NULL for an unbound Session. Location of the source file and personal File scope have no bearing on this value. |
| `session_id`, `generation` | Required canonical Talos Session and history generation. These survive process and adapter restarts. |
| `turn_id` | Nullable. Always NULL for public `sessionPublish`. Later verified tool events and explicit saves can carry their own source Turn. Never infer it from time, current activity or last message. |
| `producer`, `agent_id`, `tool_call_id` | Record `sessionPublish`, caller kind and bound Agent if known. Keep the tool call NULL. A future `generatedTool` needs independent call evidence. For `userSave` both IDs are NULL. |
| `work_id` | Nullable. Retain only an independently verified association. |
| `delivery_group` | Optional label scoped to caller, owner, Computer, Session and generation. No ordering barrier, authorization or version selection. |

A Project Session publishing a temporary PDF retains its Project ID.
Publishing an identically named file in a non-Project Session keeps NULL.
Each revision has an immutable origin. Session membership records where
that revision is displayed. A verified Turn occurrence copied to a fork
keeps the original Session and Project as origin. A Session-only delivery
has no position in a Turn prefix and stays with its original Session.

Index owner and Project by publication order. Retain origin IDs without
cascading foreign keys to deletable Projects or Sessions. Never recycle IDs.
Redact inaccessible links at read time. Preserve `files.project_id` on
existing objects. New deliverables use personal scope even with Project
provenance. Filtering cannot grant access to File bytes.

## Identity and versions

- Key API requests by authenticated scope (user account or stable issuing
  Server authority), owning Computer and `clientRequestId`. Keep the scope
  stable across secret rotation. Reauthenticate every request. Never use
  the bearer value as a database key. An exact retry compares the original
  typed reference, metadata and body digest against the pinned operation.
  Reauthorize the saved target before returning its result. A completed
  replay needs no current native mapping. Changed payloads conflict.
  Loss of access, a retired generation or deletion cannot redirect or
  recreate the publication. Keep the key reserved even if replay is denied.
- In Stage 4 every new request creates a new Artifact and revision 1.
  Identical names, groups, paths or content do not merge submissions.
  A confirmed manual save uses a separate intent and a trusted generator
  can key its submission by verified call and item index.
- A later revision action must carry an explicit authorized Artifact ID
  and base revision through to the chosen publication. Require the same
  owner, source Session, generation and Project. Allocate the next version
  at commit. On a concurrent base change preserve the output separately
  with a `revisionConflict` notice. In a fork, offer “Save as new”.
  Never overwrite a previous File or infer a target from other outputs.

## Commit protocol

One publication owns one private upload and one archive commit. Every
host uses the same Service, Store and [FileService upload path](../../talos-rs/crates/app/talos-files/src/upload.rs).
OpenDAL and SQLite have separate durability boundaries. Keep storage I/O
outside database transactions. SQLite commit controls visibility.

1. **Resolve or replay.** Authenticate, validate metadata and check the
   [request key](#identity-and-versions) before any new ACP lookup.
   For a committed key, reauthorize and stream-compare a bounded retry
   body without storing another object. Return the original result on
   a match. An in-flight duplicate may wait or get a retryable error.
2. **Reserve.** For a new key resolve and authorize the persisted target.
   In a short write transaction pin its identity and generation, reserve
   the request and allocate a private `Uploading` File together. Enforce
   uniqueness under concurrency. Use a fresh File ID and upload guard for
   each physical attempt. A retry of an incomplete request retains its
   original target and must acquire exclusive ownership of that attempt.
3. **Write.** Stream validated bytes to the configured FS or S3 operator,
   computing size and digest. Close the writer successfully. Keep this
   File private, including for list, preview, content and attachment use.
   Reuse the existing validation and upload guard. Factor the final ready
   transition out of the ordinary upload path for this operation.
4. **Commit.** Recheck write and upload permissions, Session owner,
   Project, generation, native identity when supplied and attempt ownership.
   Serialize local checks with Session mutations. In one Store transaction
   mark the File ready, insert Artifact, revision and Session membership,
   assign a monotonic publication sequence and record the final response.
   A trusted existing File keeps its original visibility and requires
   separate authorization. No Turn or journal append participates.
5. **Respond.** After commit return [`published`](design.md#publication-result).
   Authorized readers can immediately query the revision and open the
   File. Invalidate relevant views after commit. Notification loss cannot
   alter the saved result. No group completion, Turn callback, polling
   or later confirmation is required.

### Interrupted publication

| Point | Recovery |
| --- | --- |
| During upload or after object close, before commit | Use the upload guard and [incomplete-file recovery](../../talos-rs/crates/app/talos-files/src/service.rs). Retire only the abandoned attempt's private object. Retry the same request against its pinned target. |
| Commit outcome uncertain | Reopen the operation by key and check committed state before cleanup or retry. A committed File belongs to the revision. Never delete it as compensation. |
| Response or notification lost | An exact authorized replay yields the same IDs. Refetch indexed rows on reconnect. |
| Turn starts, ends, fails or is cancelled | No publication state transition. If a tool process stops sending bytes, handle the interrupted request normally. A committed revision remains saved. |

An abandoned upload cannot race a live writer or remove a later attempt.
Do not delete the source path, a referenced File or a previously saved
sibling. Reconcile private objects on startup. Return bounded errors such
as `permissionDenied`, `conflict`, `idempotencyConflict`, `unsupportedMediaType`, `uploadTooLarge`
or `serviceUnavailable` to the caller. No failed Session row is created.

### Later manual saves

Use the [authenticated save flow](capture.md#user-save). Bind an expiring
private snapshot to the chosen preview and its verified source Turn.
Recheck confirmed digest, permissions, generation and destination. Commit
one `userSave` revision with its own publication sequence and idempotent
result through the same visibility boundary. A retry after confirmation
can return the authorized saved result after preview expiry. Retire unused
snapshots on expiry. Leave the original history and older forks unchanged.

## Lifecycle

| Action | Proposed behavior |
| --- | --- |
| Worktree or temporary directory removed | Retain ready personal Files and saved revisions. Project provenance never prevents Project deletion. Leave existing [Project file guards](../../talos-rs/crates/orchestration/store/src/project/store.rs#L291) in place. |
| Session clear | Remove the old generation from Session queries. Keep saved outputs in the owner's library. Hide the obsolete source link. New publications belong to the new generation. |
| Session delete | Disclose retention in the confirmation UI. Retain personal Files and revisions. Remove its display occurrences. Redact inaccessible links while preserving private revision origin IDs. Keep independent fork occurrences. |
| [Session fork](../../talos-rs/crates/orchestration/store/src/execution/turn/fork.rs) | Copy only verified Turn occurrences in the committed prefix, mapping display Turns and generation in the fork transaction. Session-only outputs remain in the original Session and owner library. Pin the same revisions. A second fork request is idempotent. |
| File or revision delete | Explain effects on historical cards, forks and report images. In the existing mark-deleting transaction, mark the revision unavailable. The FileService deletes the object and record with its existing recovery path. Reject deletion of a File reserved for pending publication. |
| After deletion | Preserve a deleted placeholder in each affected Session. Never retarget a pinned card or image. The library shows the newest remaining available revision or removes the entry if none remain. Revalidate access on preview reads and close affected grants. |

Deleting a logical source must not make a revision depend on a missing
Session row. Keep required origin IDs, redact inaccessible links and keep the
owner on the Artifact. A revision is shared by references in historical
cards and forks. Confirming deletion removes that revision for all such
references. File deletion never deletes the original checkout file.

The proposed retention default is explicit user deletion. There is no automatic
expiry for published revisions. Owner storage usage grows with retained versions.
Do not share stored bodies across unrelated deliveries or delete a reused tool
File as compensation for failed publication.

## Migration and rollout

Add the next [immutable SQLite migration](../../talos-rs/crates/orchestration/store/src/migration.rs)
after the latest allocated version, preserving all shipped checksums. Update schema version,
isolated [execution initialization and shared join](../../talos-rs/crates/orchestration/store/src/execution/schema.rs),
[upgrade guards](../../talos-rs/crates/app/talos-upgrade/src/guard.rs) and
schema-count fixtures together. Only exclusive startup migrates. Legacy and
unknown future databases retain fail-closed behavior.

No historical reclassification, filesystem walk, automatic backend migration
or rewriting of user conversations. Upgrade readers and routing before enabling
capture. Gate the new UI on method support for the selected Computer. Older
owners keep the Files experience. Roll back capture by disabling creation while
keeping reads, recovery and deletion available on the upgraded binary. Never
open an upgraded catalog with a binary that cannot protect private uploads.
