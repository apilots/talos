# Session Artifacts

**FEAT-069** · [Registry](../REGISTRY.md) · [Talos Client](../feat-070-talos-client/commands.md)

Artifacts is the Web and Desktop library for files on one Computer. A file
can be uploaded, sent in a conversation, published as a deliverable, or used
in more than one of these ways. Files owns the bytes and access checks.
Session history records inputs. The publication catalog records deliveries.

## User experience

The sidebar opens the library at `/files`. The Session overview menu opens
a compact collection in the right workspace. Agent details use the same
[collection](../../talos-app/web/src/features/artifacts/ArtifactCollection.tsx).
**View in library** preserves the Computer, Session and selected tab.

| Tab | Membership | Query |
| --- | --- | --- |
| **ALL** (default) | Accessible files in the current scope, including historical files | `files.list` |
| **Attachments** | Files users sent as conversation input, including additional input and reused files | `files.list({ attachmentsOnly: true })` |
| **Artifacts** | Explicit Session publications, optionally filtered by originating Project or No Project | `artifacts.list` |

For example, uploading `data.csv` in the library opens **ALL** on that
Computer. Sending it in two Sessions adds it to both attachment lists and
once to the global attachment list. Publishing `report.pdf` in the first
Session adds it to **ALL** and **Artifacts**. Sending that PDF in the second
Session also makes it an attachment there. Its origin remains the first Session.

The library groups cards or rows by local date. File views use creation time
and publications use publication time. Search matches filenames, tags and
available publication titles. Search and file type filters apply to loaded
pages, with **Load more** available even when those pages have no matches.
The compact view shows a list. Its publication count covers loaded files
and includes a plus sign when another page is available.

## Publication

Project and non-Project Sessions use the same delivery path. With Session
Artifacts enabled, editing a checkout, creating a temporary file or linking
a workspace path leaves the file local. The built-in
[artifacts Skill](../../talos-rs/crates/action/skills/builtins/artifacts/SKILL.md)
guides Kernel and ACP agents to publish a requested deliverable. The
[Skill loader](../../talos-rs/crates/action/skills/src/prompt.rs) supplies
the current Session command when selected and a safe Session ID is available.

1. The [CLI](../../talos-rs/apps/cli/src/artifacts.rs) reads one regular
   file and sends its bytes and metadata through the Gateway. The source
   path is local to the caller.
2. The [service](../../talos-rs/crates/orchestration/service/src/file/artifact.rs)
   resolves an eligible Session, checks history and Project access, and
   derives the owner, generation, optional Project and Agent. A user acts
   within their account. A trusted local shared Server can publish for the
   resolved owner. Listing and downloading require user access.
3. [FileService](../../talos-rs/crates/app/talos-files/src/artifact.rs)
   reserves a personal File for that owner and streams the validated bytes
   through the configured [OpenDAL storage](../../talos-rs/crates/app/talos-files/src/storage.rs)
   on local FS or S3. The Project identifies the source of the delivery.
4. The [execution store](../../talos-rs/crates/orchestration/store/src/execution/artifact/mod.rs)
   rechecks the destination and commits the ready File, Artifact, revision,
   Session output and retry result in one SQLite transaction.

### Publication result

A successful publish is immediately available, even before the first Turn.
Finishing, cancelling or failing a Turn leaves a committed publication intact.
Each new publication starts at revision 1, including repeated filenames.

```json
{"status":"published","clientRequestId":"req_72","sessionId":"s7","artifactId":"art_5","revision":1,"fileId":"file9"}
```

After an uncertain response, retry with the same caller, request ID, target,
metadata and bytes. The service rechecks access and verifies the content
digest before returning the saved result. Reusing the key with changed
metadata or content produces a conflict.

## Public API contract

| Gateway method | HTTP | Behavior |
| --- | --- | --- |
| `artifact/publish` | `POST /v1/artifacts` | Multipart metadata and one file. Metadata includes `target`, `clientRequestId`, `filename` and optional `title` and `deliveryGroup`. |
| `artifact/list` | `GET /v1/artifacts` | Optional `sessionId`, `fileId`, `projectId`, `withoutProject`, `cursor` and `limit`. Returns `{data, nextCursor}` in descending publication order. |
| `file/list` | `GET /v1/files` | Existing file filters and pagination with optional `attachmentsOnly` and `sessionId`. |

A [target](../../talos-rs/crates/common/types/src/artifact.rs) uses
`kind: "talos"` with `sessionId` or `kind: "acp"` with `nativeSessionId`
and optional `providerId`. An ambiguous ACP binding requires the Talos
Session ID. The response always identifies the Talos Session.

The [attachment query](../../talos-rs/crates/orchestration/store/src/execution/timeline/mod.rs)
uses admitted user file blocks in visible standard and primary Sessions,
including eligible inherited primary history. It excludes private Work and
Swarm history. Distinct file IDs feed the existing File catalog before
pagination. **ALL** keeps the broader [Session file rules](../../talos-rs/crates/app/talos-files/src/catalog.rs),
so it can include files outside both filtered lists.

The [publication query](../../talos-rs/crates/orchestration/store/src/execution/artifact/list.rs)
applies owner and optional filters before pagination. A Session filter selects
outputs in its current generation. `projectId` and `withoutProject` are
mutually exclusive. The latter matches publications created without a Project.
Artifact pages default to 50 entries and accept up to 100.

### Source and occurrence

Rust and TypeScript share `ArtifactInfo`. It wraps the existing optional
`FileInfo` with publication identity, revision, status, title, producer,
timestamp and source information. Each view uses the same File ID for actions.

- `origin` identifies the producing Session and generation when visible.
  It can also identify the Project and Agent. Session publication leaves
  Turn, tool call and Work IDs empty. `projectState` distinguishes `linked`,
  `none` and `unavailable`.
- `occurrence` identifies the Session and generation being listed. It is
  null in global results. The same file can be reused without changing origin.
- Saved entries carry a ready File. Global results omit deleted files.
  A Session list can retain a deleted entry with no preview or download.

## Routing and preview

The global library uses the selected Computer. A scoped link uses its
explicit Computer or a uniquely resolved Session binding. If the binding
is unknown, the UI asks the user to reopen Artifacts from the conversation.
Direct hosts without publication support keep the two File views available.

[File details](../../talos-app/web/src/features/artifacts/FileDetails.tsx)
look up the authorized publication by `fileId` on the file's Computer,
independently of the current Session and loaded pages. Only accessible
sources offer navigation. Metadata edits, deletion and downloads use Files.

[Thumbnails](../../talos-app/web/src/features/artifacts/Thumbnail.tsx)
acquire preview grants while visible, reuse PDF rendering and show HTML as
a static image. Opening a file uses the existing workspace
[FilePreview](../../talos-app/web/src/features/files/components/FilePreview.tsx)
with the registered File ID. A saved file remains readable after the local
source changes or disappears, provided the owning Computer is online and
the user still has access. Live workspace links continue to use their paths.
