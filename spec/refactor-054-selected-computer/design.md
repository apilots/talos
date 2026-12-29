# One selected Computer per machine operation

Status: implemented

## Product decision

A user enters a Computer view before assigning work. In view A the user operates A only. To work on B, the user opens B's view. B may be remote even when the client runs on A. Switching views changes the target for new work. It never redirects an existing Turn, upload, preview or queued item. The same account on both machines does not make their files interchangeable.

This supersedes the cross-machine file lookup and aggregation rules in [refactor-053](../archive/2026/refactor-053-worker-ownership/design.md). Preserve the existing client APIs and same-machine behavior. Deliberately retire transparent access to another machine's files by ID, including historical references. No transfer, replication or global file library is in scope.

## Resolve the target once

The [client](../../talos-app/web/src/shared/api/client.ts) binds the selected Computer before the first upload or Turn. The [product router](../../talos-rs/crates/gateway/http/src/server/product_routing.rs) authenticates and resolves that target using existing aliases and access checks. Compare canonical identities within the destination product. A personal product can call its own Worker embedded even when its public Computer ID is B.

| User action | Request path |
| --- | --- |
| Select local A | Client → A product API → A embedded Worker by library call |
| Select remote personal B | Client → product gateway → Relay when needed → B product API → B embedded Worker |
| Select hosted Talo | Client → Server lifecycle gate → selected managed Worker over authenticated transport |

[Relay](../../talos-rs/crates/app/talos-base/src/server_product_routing.rs) carries a request to the selected product and returns its response. Preserve its authentication, preview delivery and transport. No Worker on A participates in B's operation. Never invoke Relay to search for a missing file or follow a file's recorded peer.

- Bind every machine operation to one authenticated target. An existing Session, Project, Agent or preview binding must agree with it. Reject mismatches before dispatch. Keep established local product context and previously authorized background bindings. An ambiguous request cannot silently select embedded or another online machine.
- A worker-local resource ID is interpreted only in that target's catalog, with existing user, project and workspace checks. A missing or inaccessible ID follows existing local error semantics. Never probe another Computer, including on retry.
- Keep ordinary offline and manually stopped machines unavailable. Only the selected idle-sleeping managed Talo may be woken by Server under existing policy. A local embedded operation has no dependency on another machine's availability.

## Ownership and removals

Server owns the external protocol, authentication, access policy, Computer directory, routing, registration, lifecycle and necessary coordination. It may stream bytes and serve existing account directories and projections. The selected Worker owns business execution and local data through the existing Manager, Agent and Harness APIs. Use the same implementation for local tools and external commands. Keep the transport choice at composition. Reuse existing code and remove redundant paths without adding a replacement router, cache or storage model.

### Files

Before this change, the [file gateway](../../talos-rs/crates/orchestration/service/src/service/file_gateway/mod.rs) could override selection using a recorded file owner. A single remote list wrote an index. A Session list could inspect Server events and query other Workers. An attachment miss could return to Server. Remove all four behaviors.

| Surface | Required change |
| --- | --- |
| Upload, metadata, update, delete, content and preview | Forward to the selected Worker only. Bind preview grants and subsequent range reads to the original authorized target. Keep local streaming and bounded remote I/O. |
| Library, composer and Session files | Use the Worker's catalog and local Session journal. Apply references, filters, sorting and cursor limits once before returning the page. Remove Server target grouping, reference batches, page merging and per-page registration. |
| Project files and deletion | Validate project affinity. Ask only the selected owner about files. Remove the additional embedded catalog check for remote projects. Keep the project intact if the owner cannot confirm deletion is safe. |
| Kernel, ACP, MCP and tool output | Store and resolve attachments locally. Remove foreign-ID retries in [the reader](../../talos-rs/crates/app/talos-worker-files/src/reader.rs), reverse attachment RPC wiring and Server fetches. Retain local validation, limits and ordering. Prevent old peer records from triggering remote reads, updates or deletes in [FileService](../../talos-rs/crates/app/talos-worker-files/src/service.rs). |
| Server persistence | Delete the unreleased file_routes migration, its writes and all owner discovery from events. Keep published migrations intact. Keep the embedded Worker's actual catalog. |
| Client exceptions | Keep product-owned Agent metadata. Scope machine-file uploads and reads to the Agent's Computer, including creation before a Session exists. Do not infer a host from a bare file ID. |

Keep file storage credentials, FS/S3 access and catalog decisions in the Worker. A configured S3 backend remains valid. Remove direct file implementation dependencies from orchestration services as existing Worker contracts take over. Keep embedded construction in the composition root. Do not introduce network loopback or duplicate business logic for embedded hosts.

### Other machine operations

- Keep Session, Project and Agent directory bindings for authorization and discovery. Do not create per-resource location tables to override selection. Server account and node management remain independent of the selected machine.
- Worker owns Turn admission, queue, Subagent tree, cancellation, tools, Goal/Loop definitions, scheduling and settlement. Reuse local state for both API and tool entry points. Remove repeated directory initialization and duplicate active-session queries where equivalent. Preserve transactional admission, path uniqueness and settlement guards. Fold unreleased child creation time and Goal evidence changes into the migrations introducing their respective features. Preserve ownership, import and concurrency constraints.
- Keep historical import acknowledgements and required event projections. The due time in worker_automation_routes serves managed wake coordination only. Ordinary Workers schedule locally. Server must never run a substitute scheduler or accept work on behalf of an offline Worker.

## Upgrade and cutover

Handle historical local data at startup through [Upgrade](../../talos-rs/crates/app/talos-upgrade/src/lib.rs) before serving requests. Desktop uses its embedded Worker. Reuse its existing catalog and configured storage in place when shared. Convert only differing layouts once, with safe restart. Preserve IDs, tags, access scope, object keys and historical messages. Never route a live request to the old owner.

The embedded catalog already uses the same database connection and object coordinates after Upgrade. A local file has a storage ID and object key. Ignore old synchronized peer-only rows without deleting their metadata. The standalone catalog has no peer column. Neither stores a second mapping from file IDs to Computers. A local Session history query can filter files within this catalog. It must never discover a target Computer.

For the controlled cloud Talo installation, quiesce writes and back up the catalog and storage configuration. The operator can transfer any remaining same-host records to the intended Worker's catalog before enabling traffic. Verify ID counts, scopes and sample reads against the configured backend before resuming. Restore the backup on failure. Do not ship a general-purpose cloud migration service.

Only locally owned entries are actionable or listed. A foreign reference in history remains visible as history and cannot fetch bytes. Open the original Computer to access its files. Do not copy data, reassign ownership or delete old rows on lookup. Audit legacy project bindings and avatar references before rollout for inaccessible entries or orphaned objects. Preserve data when ownership cannot be established.

Check supported Worker versions before retiring the reverse RPC. Preserve published protocol identifiers and handle unsupported requests without fetching from another machine. Keep unrelated Relay and synchronization protocols outside this change.

## Verification

Use existing focused tests with separate A and B stores and request counters. Replace the cross-manager merge expectation in [project lifecycle tests](../../talos-rs/crates/orchestration/service/src/service/project_lifecycle_tests.rs) with isolation checks.

1. In A, upload before the first Turn, list multiple pages, preview, attach, update and delete. Verify A alone serves the operation and Server never reads or writes file_routes or scans file events for ownership.
2. Seed a B-only ID in an A Session, an old route and a peer record. Exercise list, read, preview, range, mutation and model attachment paths. No B call, wake, mutation or byte disclosure. Reject mismatched project and Session bindings.
3. Enter B from the same client through Relay. Verify B can use its own files with zero A Worker calls. Switching back cannot retarget an active preview. Disconnect B and verify no fallback to A.
4. Exercise managed wake, manual stop and unrelated offline nodes. Verify project deletion checks only its target. Check avatar selection, same-machine FS/S3, account isolation and existing pagination behavior.
5. Verify queue, Subagent and Goal/Loop operations stay on the selected Worker. Local tool calls do not round-trip through Server. Preserve managed wake hints and projection delivery.
