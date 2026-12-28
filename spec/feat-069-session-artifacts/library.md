# Artifacts library · Web and Desktop

[FEAT-069](design.md) · Accepted UI and implementation plan · 2026-12-28

The library uses the product shell and shared workspace on desktop and
narrow screens. The design prototype and visual fixtures stay local.

## Navigation and collection ownership

Replace the Files page, its view state and the Agent file list. Keep the
`/files` route, workspace owner and existing saved links. Use Artifacts in
the sidebar and title. The library and Session panel share three filters in this order.

- **ALL** is the default. Use the existing File list, including personal uploads,
  historical files and authorized Session references.
- **Attachments** uses the same list with `attachmentsOnly: true`. Match direct
  user file blocks in admitted messages, including additional input and files
  selected from the library. Resolve visible current generations on the selected
  Computer before File permissions, tags and cursor pagination. Reuse the public
  user input view and inherited Primary sources. Exclude private Work and Swarm
  history. An upload alone does not create an attachment.
- **Artifacts** uses `artifacts.list` for committed publications. Project and
  No Project filters apply here. Published files sent back as input can appear
  under both filters. No list subtraction, guessed authorship or new stored flags.

Preserve the selected filter when opening a Session in the library. A personal
upload switches to ALL on success. Only exact file IDs in authorized publication
results contribute origin labels. Project links select Artifacts. While details
are visible, use the optional `fileId` filter on `artifacts.list` for that File's
current authorized origin, independent of loaded list pages. Remove stale links
on loss of access. Preview and metadata retain their own File permissions.
The composer retains its own input scope and attachment validation.

Use the existing Session overview popover. Below Project/branch and
Subagents, put a single Artifacts row with a count and chevron. Read while
open. Reuse the Session query, indicate partial counts with a plus and
never add a top-level button. Opening it selects the Session's one
Artifacts workspace tab. Bound Agent details embed the same compact list.
Selection opens the registered file tab, preserving the list, other tabs
and conversation. Open in library carries the Session and Computer and
offers a removable filter. Explicit Session scope follows the owner across
navigation. A missing Computer or authorization failure cannot redirect
a request to another Computer. Closing a panel never deletes files.

## Component and interaction contract

- Keep the app shell, shared controls, theme tokens, focus handling and
  narrow workspace dialog. With no existing width preference, a file or
  Artifacts tab requests 46% of the viewport up to 820 px. The workspace
  still owns minimum widths and user resizing. Library content is capped
  at 1150 px. Use
  container width to change three columns to two and one at 820 and
  540 px. Cards use a 1.88 aspect ratio, 12 px corners and 16 px gaps.
  Compact rows use a thumbnail, name, type, size, time, download and menu.
- Show the current server order, grouped by local calendar day. Use
  publication time for Artifacts and creation time for Files. Distinguish
  unbound, inaccessible and unknown sources. Resolve names from authorized
  project and session data. Only expose navigation when a target exists.
  No filename deduplication, speculative Turn association or code scanning.
- Project and No Project filters are server-side. Apply type, filename,
  title and tag filtering to loaded pages only. Disclose partial results,
  preserve Load more on an empty filtered page and reset on scope changes.
  A deleted occurrence has no preview or download.
- Only visible thumbnails may prepare resources. Reuse file preview grants,
  PDF rendering and content classification. A card must never run uploaded
  HTML, load a live browser, or bind a local filesystem path. Use bounded
  inert previews or a format icon for unavailable content. Short Markdown
  files use a title cover with the document format, without raw link syntax
  or invented text. Reuse the
  existing full preview, source toggle, position and download controls.
- More offers preview, details, download, authorized source navigation
  and confirmed deletion. Details show origin, revision when known, tags
  and editable string metadata. Keep mutations scoped to the original
  Computer. Invalidate both collections and close affected tabs on delete.
  Existing bytes and origin remain immutable.
- Respect the current Computer capability. Connections reports the relay
  capability only. For a relay, query the selected Computer through the SDK
  and let it authorize the request. On a direct host without Session Artifacts,
  preserve the authorized ALL view. Distinguish loading, retry,
  no publications, no matches, offline and unsupported preview. A visible
  collection refreshes on open, focus, reconnect and user refresh. Refresh
  visible File and Artifact lists every 30 seconds in the absence of a commit event.
  Never require Turn completion. No new event, database or state store.

## Implementation sequence and acceptance

1. Expose the existing SDK list through the Web and Desktop client
   adapters. Share owner-scoped query keys, cursor handling and existing
   File mutations. Check desktop-local, remote and unbound selection.
2. Replace the old route component. Compose all three views
   from one collection, filters, thumbnails and row actions. Verify the
   grid and list states, keyboard navigation and repeated searches.
3. Integrate the Session menu, Agent panel and right workspace. Verify
   the menu opens only its own Session, no duplicate tab, navigation
   back to the library, continued preview after source removal, and a
   new publication while a Turn is still open.
4. Exercise details, edits, download and delete through the File API.
   Review the empty, failed, paginated, dark and narrow layouts. Extend
   the existing UI and workspace preview fixtures. Run repository checks,
   frontend tests and builds and compare browser screenshots with the
   reference at 1440 × 930 and 390 × 844.

Manual save from local paths, version history, linked media capture,
Turn cards and offline replication remain separate product increments.
