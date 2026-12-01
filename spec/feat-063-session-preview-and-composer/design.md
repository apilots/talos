# Session file access and composer placement

Status: draft

## Outcome

Open an explicitly referenced file on the Session's local Desktop Computer in
the existing right-side Preview, whether the file lives in a repository,
worktree, or another location readable by that Worker process. Give a new chat
a Computer, project and Git checkout choice directly below the existing
composer. The working directory determines relative paths and the initial agent
directory. File access follows the Session's saved Computer and its access
policy.

## Current behavior

| Concern | Current implementation |
| --- | --- |
| Session path routing | [The right workspace](../../talos-app/web/src/app/layouts/RightWorkspace.tsx) opens a `sessionPath` preview. [TalosService](../../talos-rs/crates/orchestration/service/src/service/file_preview.rs) loads the authorized Session and addresses its saved execution Worker. |
| Directory precedence | [SessionService](../../talos-rs/crates/orchestration/service/src/session/service.rs) verifies the bound worktree first, then resolves the project or explicit Session directory. Preview falls back to the saved Worker Workspace. |
| Root enforcement | [The Worker](../../talos-rs/crates/orchestration/service/src/fs/preview.rs) pins a [root directory](../../talos-rs/crates/common/fs/src/rooted.rs). A path outside that root or an escaping symlink is denied. A file in the original checkout is outside a sibling worktree. This is an explicit [FEAT-051 contract](../feat-051-unified-preview/design.md#p2-r1--sources-and-owned-reads-t1t6) and part of [E2E group 21](../../talos-e2e/scenarios/21_resource_preview/README.md). |
| Discovering references | [Message link opening](../../talos-app/web/src/shared/lib/open-resource.ts) sends recognized Markdown file links and path citations to the same right-side Preview. Inline code uses heuristics. Paths with spaces can use explicit Markdown links, and ordinary text remains ordinary text. |
| Composer placement | [ChatComposer](../../talos-app/web/src/features/chat/components/ChatComposer.tsx) already has a project row below the text and run controls. [New Chat](../../talos-app/web/src/pages/chat/ChatHomePage.tsx) gets its Computer from the rail and scopes its draft and pending request accordingly. `useComputers` keeps managed Talo separate from the generic selection, so the draft needs the canonical personal-Talo identity from its existing owner. |
| Git creation | [The worktree directive](../../talos-rs/crates/orchestration/service/src/session/worktree.rs) is parsed from a human message. [The Worker](../../talos-rs/crates/orchestration/service/src/fs/worktree.rs) fetches `origin/main` and creates a detached worktree. [StartTurnRequest](../../talos-rs/crates/common/types/src/turn_api.rs) carries node, project and directory, with no typed Git placement. |

### Format coverage

| Format | Existing viewer and limit |
| --- | --- |
| Markdown, source, text, JSON, CSV and TSV | Markdown renders with a source toggle. Text and structured text use the source viewer, with line and encoding controls. Large Markdown uses the text viewer. Plain CSV/TSV display as text. |
| HTML, images, audio and video | HTML uses the isolated browser surface and can switch to source. Images and media depend on the host viewer's supported MIME and codecs. SVG safety and codec coverage are specified in group 21. |
| PDF | Existing paged PDF viewer. |
| Office and OpenDocument | DOC/DOCX, XLS/XLSX, PPT/PPTX and supported OpenDocument variants are converted to PDF by LibreOffice on the owning Worker. Converter availability, file size and conversion success affect rendering. |
| Archive or unsupported binary | Show size, MIME and filename with original download. Desktop can offer supported native Open in actions. |

[FilePreview and its display router](../../talos-app/web/src/features/files/components/FilePreview.tsx)
and [Worker document preparation](../../talos-rs/crates/orchestration/service/src/file/preview.rs)
remain the format owners. Bytes come through the existing preview contract.
Files upload admission is a separate policy. No new format renderer is proposed.

## Preview access

- For a verified local Desktop Session, a deliberate file open may read a regular
  file anywhere the owning local Worker's OS identity can read it. Absolute
  paths and local `file://` paths resolve on that Computer. Relative paths start
  at the saved Session working directory, including explicit parent references.
  The inline citation parser keeps current heuristics for clickable code.
- Resolve explicit absolute paths independently of the project/worktree
  directory. This permits opening an existing local file even when the old
  checkout disappeared. Resolve relative paths against the verified checkout
  and report the unavailable working directory when it is missing.
- Authorize the expansion in existing product composition using the trusted
  Desktop main/App Server path and the actual saved local Worker identity.
  Reuse actor/session checks. Browser Web, shared Server access and Talo or
  outbound Sessions continue under their authorized directory boundaries in
  this draft. A Desktop client viewing such a Session follows the same rule.
- Preserve current in-root document assets and resource-style relative paths.
  A deliberate open outside the authorized directory issues a short-lived grant
  for that exact file. Pin the opened file and give the resource origin its
  opaque entry identifier. A renderer request can fetch that file and generated
  derivatives. Adjacent paths, directory listing and other host reads require
  separate authority. An explicit Markdown document link can open its target in
  a separate tab using the original document location, including for relative
  links. Out-of-root HTML displays the entry with its existing isolation. Any
  missing adjacent assets can be explained in the viewer.
- Follow OS read permissions and accept regular files. Validate the opened
  handle against replacement races and resolve an explicitly selected symlink
  on its owning Computer before granting its target. Preserve one-MiB range
  reads, expiry, current actor checks and revocation. Use existing localized
  errors for missing, denied, offline and unsupported cases. Resource delivery
  retains isolated rendering and cannot authorize additional paths.
- Right-workspace layout, native Open in behavior, agent permission mode,
  attachments, and Files upload remain under their current owners. Clicking
  Preview does not attach bytes to a prompt or change any working directory.

## Composer interaction

The editor and existing attachment, permission, model, effort and send
controls retain their current layout. Replace the project-only bottom row
with **Computer**, **Project** and a three-dot **Additional settings** button.
The settings button appears for a confirmed Git project and uses an accessible
name that identifies it. Each popup is anchored to its bottom-row control and
opens upward when the composer is near the viewport bottom.

| Control or state | Expected interaction |
| --- | --- |
| Computer | Desktop presents **Local** and the actor's **Talo** when these are available as authorized choices. On Web, only a genuinely available authorized server Computer can appear, with a label that identifies it as such. An unavailable selection has a visible state and blocks submission. An eligible sleeping Talo follows its existing wake path. |
| Project | Reuse the searchable list and project-management entry, filtered by the selected Computer and product scope. Include **No project**. Changes clear Git placement for the prior project. |
| Git project, New branch off | The **Branch** picker defaults to the project's current checkout and lists local refs. Selecting another existing local branch uses its registered checkout when it lies within the actor's authorized project scope. Otherwise the Worker creates an isolated linked checkout for an unoccupied local branch. An inaccessible checkout or a concurrent Git occupancy conflict produces a typed error. A detached project can still use **Current checkout**. |
| Git project, New branch on | **Base branch** lists local and remote-tracking refs, with the selected local branch as the initial base. A detached checkout requires an explicit base ref. The first submitted Turn creates a named branch in a new worktree, using an automatically assigned name tied to the Session. Choosing a base leaves both the project checkout and the base ref untouched. |
| Plain directory, no project, capability unknown | Hide the settings button. When repo capability or ref verification fails, show the owning error and preserve the draft. |
| Established Session | Render bound Computer/project as read-only context if the existing composer shows placement. Keep checkout identity visible through existing Session status. Existing textual worktree commands retain their current behavior. |

On a draft Computer change, open the target context's existing per-Computer
draft and restore the source draft when returning. Project options are scoped
to that target, and a selection from a previous project or Computer never
enters an unrelated first Turn. Reuse account/Computer draft keys and existing
pending-request ownership. An initial render or passive resize never focuses a
selector. Search focuses on explicit open, Escape restores focus to the owning
control, and narrow settings allow inline ref search inside the same popover.

## Admission and ownership

Use the existing Computer and personal-Talo bindings, project access and
Worker environment. A new Home chat on Talo uses a new Session ID and the owning Server route.
The [reserved Talo conversation](../feat-054-managed-talo/design.md#73-talo-专属对话)
retains its existing project-free binding. A sleeping Talo can wake through the
existing lifecycle when the user selects a project that needs Git inspection.
The selected Worker verifies Git capability and provides searchable full ref
identities using the authorized project. Project detection
uses the actual checkout and support for nested project paths. The client
never guesses Git presence from directory names.

Add one typed, optional Git placement to the existing first-Turn request.
Its variants identify an existing local branch or a new branch based on a typed
ref. An omitted value uses the saved or default checkout. Existing callers and
text commands retain that default. Validate placement against the actor,
selected Worker, authorized project, repository identity and advertised ref.
Use the full ref and verify it on the Worker for that request. No implicit
fetch or branch switch occurs during draft selection. Perform placement on
first-Turn admission, before executing agent input. Use the existing request
identity for retries and persist the real Session worktree binding. Retries must
reuse or clean up only the resources created by the same admission attempt.
Reject a new placement on existing sessions. If an explicit placement and a
text worktree directive occur in the same initial request, report the conflict.

Keep the current preview Service, Worker range I/O, isolated delivery, SDK and
UI contracts. The Service owns access policy. The Worker owns file handles,
conversion and Git operations. The renderer consumes typed placement/capability
results. Use the canonical wire model and error contract through App Server,
HTTP, SDK and Worker transport as applicable.

## Verification strategy

- Extend existing directory and Session Preview coverage for outside files,
  sibling worktrees, missing former worktrees, symlinks, exact-file grant
  scope, revocation and cross-Computer denial. Preserve the registered-file and
  format matrix scenarios. Update the negative expectation in group 21's
  Desktop case while preserving the boundary for Web and remote Sessions.
- Verify Git selection against a local fixture with local and remote-tracking
  refs, a non-Git project, a detached checkout, an occupied branch and a stale
  ref. Send the request twice under one request ID and confirm one named branch
  and checkout. Confirm an existing session retains its selected Worker and
  project through refresh.
- Exercise a hosted first-Turn run with representative Composer and Preview
  behavior through real services. If full Local/Talo topology needs a local
  fixture, report that acceptance separately and keep representative gated
  coverage. Verify keyboard focus and popup positioning on wide/narrow Web and
  Desktop.

## Review decisions

1. Confirm host-wide access starts with trusted local Desktop. A broader Talo
   policy needs its own mapping between the actor and filesystem identity.
2. Confirm the two Git modes, including an isolated checkout for a selected
   existing branch and a Session-assigned name for a fresh branch.
3. Confirm draft ownership when switching Computers. Each Computer restores
   its own draft and pending request.
