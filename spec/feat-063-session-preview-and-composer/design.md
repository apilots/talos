# Session file access and composer placement

Status: active

## Outcome

Open any regular file readable by the Session's execution filesystem in the
existing right-side Preview. The Session's Workspace, project and worktree
determine the starting directory for relative paths. Absolute paths open on the
same Computer, including locations outside those directories. Give a new chat
a Computer selector and Git placement below the existing composer, alongside
the current project picker. The composer supports in-place branch development
and an independent worktree bound to the same Session.

## Scope and ownership

FEAT-063 extends the Session path source described in
[FEAT-051](../feat-051-unified-preview/design.md). The existing product preview
contract owns format dispatch and resource lifecycle. Git placement belongs to
the existing Session admission flow and execution Worker. Existing project
components own project search, selection and registration. File upload, agent
permission modes, project management and document renderers have their own
contracts.

## Current behavior

| Concern | Current implementation |
| --- | --- |
| Session path routing | [The right workspace](../../talos-app/web/src/app/layouts/RightWorkspace.tsx) opens a `sessionPath` preview. [TalosService](../../talos-rs/crates/orchestration/service/src/service/file_preview.rs) loads the authorized Session and addresses its saved execution Worker. |
| Directory precedence | [SessionService](../../talos-rs/crates/orchestration/service/src/session/service.rs) verifies the bound worktree first, then resolves the project or explicit Session directory. Preview falls back to the saved Worker Workspace. |
| Root enforcement | [The Worker](../../talos-rs/crates/orchestration/service/src/fs/preview.rs) pins a [root directory](../../talos-rs/crates/common/fs/src/rooted.rs). A path outside that root or an escaping symlink is denied. A file in the original checkout is outside a sibling worktree. This is an explicit [FEAT-051 contract](../feat-051-unified-preview/design.md#p2-r1--sources-and-owned-reads-t1t6) and part of [E2E group 21](../../talos-e2e/scenarios/21_resource_preview/README.md). |
| Discovering references | [Message link opening](../../talos-app/web/src/shared/lib/open-resource.ts) sends recognized Markdown file links and path citations to the same right-side Preview. Inline code uses heuristics. Paths with spaces can use explicit Markdown links, and ordinary text remains ordinary text. |
| Composer placement | [ChatComposer](../../talos-app/web/src/features/chat/components/ChatComposer.tsx) already has a project row below the text and run controls. [New Chat](../../talos-app/web/src/pages/chat/ChatHomePage.tsx) gets its Computer from the rail and scopes its draft and pending request accordingly. `useComputers` keeps managed Talo separate from the generic selection, so the draft needs the canonical personal-Talo identity from its existing owner. |
| Project picker | [ComposerProjectContext](../../talos-app/web/src/features/chat/components/ComposerProjectContext.tsx) owns search, selection and the add menu. The [project directory dialog](../../talos-app/web/src/features/projects/components/ProjectDirectoryDialog.tsx) owns browsing, folder creation and project registration. |
| Git creation | The [Session worktree owner](../../talos-rs/crates/orchestration/service/src/session/worktree.rs) parses a small set of leading human-message forms. The [Turn service](../../talos-rs/crates/orchestration/service/src/turn/service.rs) already applies the resulting worktree binding before constructing the execution context. [The Worker](../../talos-rs/crates/orchestration/service/src/fs/worktree.rs) fetches `origin/main` and creates a detached worktree. [StartTurnRequest](../../talos-rs/crates/common/types/src/turn_api.rs) carries node, project and directory, with no typed Git placement. |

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

- A normal file open in the right workspace immediately starts read-only
  Preview. Talos adds no approval step or directory allowlist. The Worker
  opens any regular file the Session's execution filesystem identity can read,
  including sibling repositories and paths outside its Workspace, project and
  worktree. OS file permissions apply.
- Resolve absolute paths and local `file://` links on the saved execution
  Computer, independently of whether a former checkout still exists. Resolve
  relative paths, including explicit parent segments, from the current saved
  Session working directory. With a bound worktree, `./README.md` opens a file
  in that checkout. An absolute path outside the worktree still opens on the
  same Computer. Resolve symlinks with the same filesystem identity
  and use the open handle to keep reads consistent with the selected file.
- Desktop and Web route through the owning Session. A Local Session reads the
  local execution filesystem. A Cloud Talo Session reads its Worker filesystem,
  including locations outside project directories visible in that runtime. Use the
  authorized actor/Session and the Worker's execution identity and mounts. A
  gateway or relay delegates to that Worker. When the owning Worker is
  unavailable, return its typed error without reading on another machine.
- For a Local Session in native Desktop, make the actual read-only open
  under the installed app's OS identity. Keep the existing right-side tab loading while the system
  handles a native prompt. When the OS authorizes the read, finish the same
  Preview automatically. The application presents no permission preflight or
  custom approval dialog. When the OS refuses a read without a prompt, or
  the user declines the system prompt, report the final open failure within
  the existing tab. macOS prompts in system-managed locations such as
  [Documents](https://developer.apple.com/documentation/bundleresources/information-property-list/nsdocumentsfolderusagedescription).
  [OS permissions and ACLs](https://developer.apple.com/documentation/security/accessing-files-from-the-macos-app-sandbox)
  may return a final error without offering consent.
- Keep the existing Preview prepare/read/close lifecycle, transient resource
  IDs, bounded range reads and isolated rendering. A resource ID is delivery
  state created automatically as part of an open, with no user approval or
  permission change. Keep browser assets in the document's existing isolated
  resource context. The embedded document cannot invoke the general Session
  path reader. A file link clicked from a Preview follows the same direct-open
  flow, with relative document links resolved against the source file location.
- Use the existing localized tab status for missing files, final open failures
  and unsupported formats. Keep Files upload, agent permissions,
  attachments, and native Open in under their current owners. Preview is a read
  operation and leaves the Session working directory as saved.

## Composer interaction

The editor and existing attachment, permission, model, effort and send
controls retain their current layout. Add **Computer** and a three-dot
**Additional settings** button alongside the existing **Project** control in
the bottom row.
The settings button appears for a confirmed Git project and uses an accessible
name that identifies it. The new Computer and Git menus anchor to their controls
and open upward when the composer is near the viewport bottom. **Branch**
remains visible in both modes. The branch-creation footer appears below the
scrollable list in branch mode and remains reachable when search has no matches.
Reuse the existing project picker UI and directory dialogs.

| Control or state | Expected interaction |
| --- | --- |
| Computer | Present **Local** and **Cloud Talo**. Cloud Talo stays visible and disabled when the account lacks access or its Talo is not activated. Reuse the existing Talo status and eligibility rules, including the normal wake path for an eligible sleeping Talo. Dispatch through the existing Talo route and navigate to its main page to follow progress once the submission is accepted. |
| Project | In Local mode, reuse **ComposerProjectContext** and **ProjectDirectoryDialog** with their existing UI and actions. Changes clear Git placement for the prior project. In Cloud Talo mode, the reserved conversation owns task execution and the composer hides project and Git placement controls. |
| Git project, New worktree off | **Branch** opens searchable local branches and checks out the selected one in the current directory on send. The list footer offers **Create and checkout new branch…**. Enter a branch name and keep the selected branch as its base. Confirming the name stages the choice for the next send. The default remains the active checkout. |
| Git project, New worktree on | On send, create a new named branch in a linked worktree under the execution Computer's `~/.talos/worktrees/<id>` and bind it to this Session before running the Turn. **Branch** chooses the base. It starts from the current checkout and lets the user choose a local or remote-tracking branch. The current commit is the default when HEAD is detached. |
| Plain directory, no project, capability unknown | Hide Additional settings. When repository capability or ref verification fails, show the owning error and preserve the draft. |
| Existing Git Session | Use the same worktree entry while idle, including when the Session is already on a branch or bound to a worktree. Show its bound Computer, project and checkout. Enabling **New worktree** creates a new checkout and replaces the active Session binding on the next send. The previous checkout remains available. |

On a draft Computer change, open the target context's existing per-Computer
draft and restore the source draft when returning. Project options are scoped
to that target, and a selection from a previous project or Computer never
enters an unrelated first Turn. Reuse account/Computer draft keys and existing
pending-request ownership. An initial render or passive resize never focuses a
selector. Search focuses on explicit open, Escape restores focus to the owning
control, and narrow settings allow inline ref search inside the same popover.

## Admission and ownership

Use the existing Computer and managed Talo bindings, project access and Worker
environment. The [Talo main page](../../talos-app/web/src/pages/home/TaloPage.tsx)
renders the instance's reserved conversation. Reuse that page and its existing
dispatch, history and eligibility owners. A rejected submission retains the
draft and uses the existing error presentation.

Cloud Talo submits the task to the instance's existing reserved conversation,
which [uses its own Computer and rejects project bindings](../../talos-rs/crates/orchestration/control-plane/src/managed_worker/access.rs).
Use its existing Session identity, and navigate to the **Talo** main page
after accepted submission. Project selection, branch checkout and worktree
binding belong to Local mode. Omit those fields from Cloud Talo submissions
and keep the Local draft and its choices available when switching back. The
Cloud Talo conversation continues to show task progress through its existing
Timeline.

The Worker that owns the selected Project or Session verifies Git capability and
returns the active checkout and full local and remote-tracking branch refs.
The request selects an authorized Project or Session by identity. The Service
resolves its saved Computer and directory. A plain directory returns no Git
context. Nested projects use their enclosing checkout, and an existing Session
uses its bound checkout. Discovery reads existing refs without fetching a
remote. The Composer searches the returned branches and uses their full ref
identities for base selection.

### Worker-owned entrypoints

The composer and the model share one Worker-local operation owner and durable
execution database. Server authorizes and routes the original Session request,
forwards the structured command to the owning Worker API, and projects returned
Worker notices into the Timeline. Worker owns Git validation, occupancy,
operation recovery, checkout binding and removal. These operations do not call
back into Server business APIs.

Selecting New worktree in the composer uses the programmatic path. The Worker
creates and binds the checkout before admitting the requested development Turn.
The existing branch mode also uses that structured path.

### Conversational worktree operations

Register a built-in tool named `worktree` as deferred in the existing tool catalog.
The model discovers it with ToolSearch and calls it before editing when a user
requests worktree development. The tool accepts a tagged action with these
operations.

| Action | Effect |
| --- | --- |
| `list` | List worktrees in the current repository, their branches and Session owners. |
| `create` | Allocate a new named branch and linked checkout, optionally from a selected base, and bind the current Session. |
| `bind` | Verify the supplied linked checkout belongs to the same repository and bind it when available. |
| `remove` | Remove an unoccupied, clean linked checkout. Preserve its branch unless `deleteBranch` is explicit. |

Session, user, Turn and tool-call identities come from the trusted invocation.
The model supplies only operation arguments. Conversational operations run in
the current Turn through the native Worker capability. The Worker verifies that
the caller owns that active Turn. Model interpretation replaces all server-side
natural-language detection, including phrase lists, negation matching, Markdown
scanning and quoted-text parsing.

After a successful binding, each subsequent tool dispatch resolves both its
working directory and sandbox roots from the Worker binding. Admission of a new
Turn also resolves the latest Worker checkout. The mutation boundary excludes
parallel tool execution and programmatic admission while changing a checkout.
Tool progress and results follow the existing execution Timeline.

### Occupancy and removal

Binding snapshots read the Worker ledger without the mutation lock or Git
subprocesses. Per-tool cwd lookup and existing Preview grant checks use this
snapshot. Preview opens and Turn admission validate the saved registration at
the owning boundary; mutations also revalidate it. Explicit checkout inspection
and list requests may invoke Git, but do not take the mutation lock.

The Worker execution store is authoritative. Product Session records and Sync
snapshots do not duplicate these execution-machine-local bindings. Checkout ownership is unique by
canonical filesystem path within this Worker. A persisted Session binding owns
the checkout even when that Session is idle. The same Session may reuse its own
checkout. A different Session receives a typed conflict. Bind and remove share
the operation boundary so a checkout cannot be claimed while removal is in
progress. A successful rebind releases the old path as part of the binding
commit. Session retirement releases ownership in the same Worker transaction.

Removal rejects a checkout bound to any Session, including the current one.
Switch or release that binding before removing it. Git protects uncommitted
and untracked content. Removal has no force option. The branch is retained by
default. Explicit branch deletion uses Git's safe deletion behavior and reports
any remaining conflict.

### One placement operation before execution

Extend start-Turn with an optional typed Git placement covering checkout of an
existing local branch, creation and checkout of a named branch, creation of a
linked worktree, or binding of an existing worktree. The Worker reuses its execution store for placement ownership and persisted bindings. The Worker verifies the current
checkout or explicitly selected full ref in the same repository.

Branch mode runs in the Session's active checkout, using the project directory
for a new Session. An already bound worktree remains the active directory.
A new branch uses the displayed base, and the Worker validates its name and
availability. Checkout conflicts, including local changes that Git cannot carry
or a branch checked out elsewhere, return typed errors before the Turn. Keep
the draft and preserve existing files and checkouts. Branch placement creates
no linked checkout. Changes to a shared project checkout are visible to other
Sessions using that directory.

Worktree creation allocates a new named branch and linked checkout together.
Use the owning execution Worker's OS home for
`~/.talos/worktrees/<id>` and assign a collision-safe name for each operation.
Omission of an explicit base uses the Session's active checkout HEAD, including
when it is detached. The original branch, checkout and uncommitted edits stay
intact. Previously saved worktree bindings continue to use their stored paths.

Apply composer placement during idle Session admission before development
execution. Tool operations use the current trusted Turn at a serial tool
boundary. Revalidate repository identity and checkout state on the Worker.
Persist the selected binding and the successful operation receipt atomically.
Keep the previous binding when creation or persistence fails.
Retries under the same request identity reuse the committed placement result.
Linked checkout creation can also recover the same operation-owned directory
if Git succeeded before the result was recorded. If named branch creation is
interrupted before its result is recorded and the branch already exists, Git
returns a conflict. The user can select the existing branch and send again.
Concurrent requests either observe the committed binding or receive the existing
conflict. The Worker accepts typed operations and uses the same application path
for composer requests and model tool calls. Retried tool calls retain the
original Turn and call identity. A new Turn may reuse a provider call identifier
without replaying an earlier Turn's worktree operation.

After binding, later Turns and relative file citations use the bound checkout.
Invalidate prior relative previews after a placement change and re-resolve
them on refresh, including after changing branches in the same directory.
Absolute file references keep resolving independently of the binding. For example,
after switching an existing Session to a new worktree, the Turn and
`./README.md` use the new checkout. An absolute file path in the original
checkout or in Downloads still opens on the same execution Computer.

Keep the current preview Service, Worker range I/O, isolated delivery, SDK and
UI contracts. The Service owns access policy. The Worker owns file handles,
conversion and Git operations. The renderer consumes typed placement/capability
results. Use the canonical wire model and error contract through App Server,
HTTP, SDK and Worker transport as applicable.

## Git placement notices in Timeline

Use the existing [Timeline notice publisher](../../talos-rs/crates/orchestration/service/src/timeline/event_log.rs)
and [system notice renderer](../../talos-app/web/src/widgets/message-list/SystemNotice.tsx)
for named branch creation and linked worktree creation. Existing-branch checkout
uses a distinct checkout action and switching copy, never creation copy. The Session placement
owner publishes a started notice when creation begins and one terminal notice
when it succeeds or fails. The success notice reports the branch and, for
worktree mode, the checkout path after the Session binding has been persisted.
A failure uses the existing typed API error in the same Timeline and blocks
agent execution. Keep the submitting draft on failure.

Associate notices with the owning Session, submission and placement operation.
Use the existing durable Timeline order and replay. Retrying the same placement
request reuses its notices and outcome. Publish before agent output and render
through the existing notice component. Represent the operation and its status
as typed data, with localized presentation and the existing error contract.
The event contains only user-visible placement details. If admission fails
before a Session exists, surface the submission error through the current
composer path.

Keep new Composer Git controls in a feature module. Keep placement admission,
Worker Git operations and notice publication in their existing backend owners
with dedicated modules for new responsibilities. The protocol, SDK and
Timeline continue through their current paths.

## Verification strategy

- Extend Session Preview coverage for files outside both Workspace and project,
  sibling worktrees, absolute paths after a former checkout disappears,
  symlinks, OS permission errors, mismatched Session ownership and wrong-Worker
  routing. Exercise a normal open without an approval step on Local and a
  representative Web/Worker route. Keep embedded document resource requests
  isolated from the authenticated Session path operation. Preserve the
  registered-file and format matrix scenarios in E2E group 21. Exercise the
  first access to a protected macOS folder with the packaged app in local
  acceptance. Verify that OS approval completes the original tab and that
  denial leaves an inline failure. Use deterministic hosted checks for ordinary
  outside-path opens and final OS errors.
- Verify that the existing project picker receives the selected Computer's
  projects and that browsing and creating directories use that same Computer.
  Retain the owning regression coverage for existing picker and dialog behavior.
- Verify branch mode selects existing local refs, creates and checks out a
  named branch on send, handles a name collision and checkout conflict, and
  reuses the active directory. Cover footer visibility during search and its
  absence in worktree base selection.
- Verify initial binding and rebinding in idle Git Sessions through composer
  settings and controlled model tool calls. Verify deferred discovery, existing
  paths, current-owner reuse, occupied-checkout conflicts, current checkout and
  explicit bases, stale refs and concurrent sends. Verify the next tool writes
  into the new checkout in the same Turn with the corresponding sandbox roots. Verify that
  default creation allocates a fresh named branch and a linked checkout under
  the Worker's home. An unchanged retry creates one branch and worktree.
  Verify the original checkout stays intact and that Turn execution and the
  right-side relative Preview both use the new checkout after refresh.
- Verify that branch and worktree creation each show a started notice followed
  by success or failure, before agent execution. Assert that replay and
  retry do not duplicate events and that failure preserves the old checkout.
- Verify Cloud Talo is visible and disabled for an unopened or inactive Talo.
  An accepted task uses the existing reserved Session and takes the user to
  its Timeline on the main page. Verify rejected dispatch preserves the draft
  and that Local project and Git selections never enter the Talo request.
- Exercise a hosted first-Turn run with representative Composer and Preview
  behavior through real services. If full Local/Cloud Talo topology needs a local
  fixture, report that acceptance separately and keep representative gated
  coverage. Verify keyboard focus and popup positioning on wide/narrow Web and
  Desktop.

## Implementation risks

- Browser media and isolated document resources have distinct access paths.
  Exercise full Session routing and embedded resource isolation together when
  widening the Session path read.
- Git checkout can change files shared by Sessions using the same checkout.
  Test occupied branches, dirty state, concurrent admission and retry behavior
  with actual Git fixtures. Worktree mode provides a separate checkout.
- Interactive OS consent depends on the packaged app identity and local OS
  state. Its acceptance requires the packaged macOS scenario in addition to
  hosted deterministic read cases.
