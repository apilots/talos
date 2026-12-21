# Worker ownership of machine-local operations

Status: draft

## Decision

Move the existing implementations of machine-local operations from product services to the Worker that owns the machine. Preserve business behavior and reuse existing machine access rules. Server continues to expose the standard client APIs. A Tool running on the owning Worker calls the same local implementation used by those APIs.

Today an embedded host injects product services in process. A standalone Worker can call back through [resource bindings](../../talos-rs/crates/app/talos-worker/src/resource_binding.rs) for files, Subagents and automation. Some callbacks result in a command returning to that same Worker. This couples local execution to the availability of the product host and splits decisions about one Session across processes.

Follow the three business APIs in [Worker business modules](../refactor-049-worker-business-modules/design.md) and the [Harness contract](../feat-065-acp-harness/design.md). Embedded hosts use [library calls](../refactor-047-embedded-worker-library/design.md). Standalone and managed Workers use the authenticated Worker transport. Both paths share admission, business rules, storage and error handling.

```mermaid
flowchart TD
    Client[Web / Desktop / TUI / SDK] --> Gateway[Standard Server APIs]
    Gateway --> Router[Authorize and resolve the owning Worker]
    Router -->|Library or RPC| Agent[Worker Agent API]
    Router -->|Library or RPC| Manager[Worker Manager API]
    Router -->|Library or RPC| Metrics[Worker Metrics API]
    Agent --> Execution[Session operations and scheduling]
    Manager --> Resources[Workspace and file operations]
    Tools[Local Harness and Tools] --> Execution
    Tools --> Resources
    Execution --> Store[Worker execution store]
    Resources --> Files[Worker file catalog and configured storage]
```

## Direct migration is required

Move the current business code and tests into their owning Worker modules. Keep existing functions, algorithms, domain types and persistence semantics wherever possible. Adapt imports, construction, storage handles and call sites around the moved code. If a module mixes product and machine responsibilities, extract the existing machine operations along business boundaries. Do not implement a parallel Worker version or introduce an equivalent service behind another facade.

- Trace each operation from its old entry point to its new owner. Show the moved implementation, its callers and the removed path together. Keep mechanical moves recognizable in the diff. Explain any necessary behavior-preserving edits.
- Delete branches made redundant by local ownership, including calls that reload a fact already held authoritatively by the same execution. Consolidate repeated adapters, request construction, encoding, response mapping and error conversion at the real transport boundary. Preserve checks that establish freshness, isolation, policy or idempotency.
- Library callers use typed methods directly. Remote callers use the existing generated Worker contracts and the same business methods. Do not serialize a local call through RPC. Avoid new pass-through traits, DTO mirrors and parallel endpoint families.
- Audit both ends of [resource RPCs](../../talos-rs/crates/common/agent-pb/proto/resources.proto) and [automation RPC](../../talos-rs/crates/common/agent-pb/proto/automation.proto). Remove dead client methods, handlers, registrations, bindings, conversion helpers and tests of obsolete plumbing when their last consumer moves. Regenerate affected artifacts through the repository tooling. Preserve transport compatibility for supported peers and document any remaining caller.
- New code must have a concrete purpose such as binding the owner, adapting a storage dependency, retaining compatibility or testing a boundary. A file-size limit alone is not a reason to fragment a business operation.

## Authority and API boundaries

Server has no Agent or Worker business implementation. Its responsibilities are external gateway and access checks, routing, node registration, lifecycle and cross-node coordination. The same rule applies when Server and Worker share a process. A request that reaches the correct Worker must not return to Server for a machine-local decision. A local Tool uses that same Worker operation without traversing either transport.

| Owner | Decisions and state |
| --- | --- |
| Server Gateway and product services | Keep current routes, SDKs, authentication, account and project access, public naming, authenticated machine selection and client event delivery. Forward operations to the bound Worker. Retain routing records and management projections needed by existing clients. |
| Server control plane | Own registration, leases, Cloud eligibility, availability, managed instance lifecycle and infrastructure wake. Fence requests against retirement, replacement and stale bindings. |
| Worker Agent API | Own local Session lifecycle, canonical reads, Turn admission, User input and queue control, child topology and execution, Goal and Loop state, scheduling and settlement. |
| Worker Manager API | Own definitions, configuration, Workspace, Worktrees, Skills, plugins, MCP and durable file resources. Expose authorized operations on resources independently of a running Turn. |
| Worker Metrics API | Report existing machine health, resource usage and execution observations. Query business state through Agent or Manager. |

Use the authenticated Computer route for machine-scoped operations, including file and automation lists. Resolve aliases once at ingress. Validate existing Session, project and resource bindings against the account. Never probe unrelated machines, select the first online Worker or silently fall back to the embedded Worker when a selected machine is unavailable. Authorize client access at ingress and validate the scoped identity, resource ownership, generation and action at the Worker. Preserve external permission modes and typed approval. Do not trust a model-supplied user, path, trigger or node. A network request cannot bypass the guards used by library calls.

Each mutable fact has one writer. A Server projection can serve existing reads where their consistency contract permits it. It cannot grant admission, consume a queue entry, resolve a Tool approval or advance a schedule. Route commands requiring current state to the owner. Reuse existing typed ports, domain types and errors. Move the business implementation with its tests. Avoid duplicate rule engines, generic proxy services and new public client protocols.

## Module placement

Paths below are relative to `talos-rs/crates/`. Keep a single business implementation per operation. These are ownership boundaries. Existing lower-level modules can remain where they are.

| Entry or module | Code to place here |
| --- | --- |
| `app/talos-worker/src/agent.rs` and `agent/{session,message_queue,subagent,automation}/` under that entry | Session execution binding, queue and dispatch, child operations, Goal and Loop. Split by complete business operation. |
| `app/talos-worker/src/manager/` | File operations under `files/` alongside existing plugin management. Keep catalog, validation and storage in `app/talos-worker-files/` so the gateway can route embedded operations without linking the full Agent runtime. Reuse `workspace/`, `config/` and Agent definitions. |
| `app/talos-worker/src/metrics.rs` | Existing observations only. |
| `agent/{harness,kernel,store}/` | Shared execution guards, Provider and Tool execution, journal and transactional data access. Keep SQL and migration logic with the owning store. |
| `app/talos-worker/src/ingress/` and `common/agent-{protocol,pb,client}/` | Authentication at the transport boundary, codecs, routing and delivery of calls. Delegate business decisions to the same entry points used locally. |
| `orchestration/{service,coordinator,router,control-plane,store}/` | External request handling, routing, registration and lifecycle, cross-node coordination and projections. Remove local execution implementations once moved. |

## Behavior by domain

### Session and queue

Keep public Session IDs, project membership, visibility, pagination, titles and history compatible. The product directory links the Session to its machine. The Worker serializes local creation, execution, recovery, clear, Fork and retirement with its existing ownership and generation checks. Project committed results back to clients. Retry an uncertain operation against its original owner and identity before accepting another execution. The Worker validates a retry against the current generation in its own journal. A replay of a completed Turn must release its admission guard. Clearing history preserves the ordinary queue and automation definitions while invalidating stale dispatch state.

A maintenance cursor alone does not make the Worker the execution owner. Before enabling autonomous operations, bind the authorized execution settings to the owning Worker even for a Session without a Turn. Reuse the existing Session configuration, model resolution, Workspace binding, approval and generation checks. Refresh or invalidate the binding on changes. Do not copy user credentials or reuse stale authorization from the last command.

Move the common preparation, admission, completion and local dispatch path with the binding. A queued message, child or scheduled Turn must be able to finish on its owner without the original request stream. Forward committed events to the existing projection in order. Replaying a projection cannot start another Turn. Observe autonomous work through the Worker revision and event cursor even when the originating client has disconnected. Resolve child identities against the authorized Worker tree before following a child execution. Server must not select the next message or reconstruct a local command from a queue snapshot.

Move the ordinary queue with its existing in-memory lifetime, ordering, limits, hold, edit, reorder, manual start, steering and cancellation semantics. Reuse one local arbitration point for user input, due Loop work and Goal continuation. Preserve the current priority and waiting-for-input behavior. Reconnects and restarts must not manufacture work. [Session communication](../feat-067-agent-work/communication.md) is an independent change. When present, its durable FIFO retains its own recovery rules and sits after ready User input and before Loop and Goal. This refactor does not introduce that feature.

### Subagents

Move the [six existing operations](../../talos-rs/crates/action/tools/src/tools/subagent.rs) behind the Agent API. Share the authorized local tree and Turn state across client and Tool calls. Preserve depth, path uniqueness, model eligibility, same-machine placement and cleanup on failed creation. Keep children out of ordinary primary Session discovery.

Keep children registered before their first Turn. Include them in cursor calculation and omit them from page results until they have Turn state. Keep the existing Tool outcome contract when execution state is missing. Wait subscribes before reading and follows the exact Turn through completion, timeout and stream lag. Send and interrupt operate on the intended running child. Follow-up requires an idle child. Competing requests must yield at most one admission. A cancelled parent, stale identity or sibling cannot acquire new authority.

### Files and attachments

[Selected Computer ownership](../refactor-054-selected-computer/design.md) governs file access, including historical references.

Move the [FileService](../../talos-rs/crates/app/talos-worker-files/src/lib.rs) operations for machine-owned resources, their catalog and their storage configuration to the Worker Manager. Preserve the [file API](../../talos-rs/crates/common/types/src/file_api.rs), personal and project scopes, original file IDs, tags, limits, MIME checks, ordering, range reads, deletion and incomplete-upload recovery. Existing FS and S3-compatible backends remain valid. Ownership identifies who operates the store and holds its credentials. It does not require every byte to reside on a local disk.

- Uploads and downloads travel through the existing client API and the owning Worker's bounded file operations. Server may stream bytes. Keep object keys, storage credentials and arbitrary host paths private.
- Kernel and ACP resolve non-empty attachment IDs through local authorized reads. Empty input bypasses the reader after independent invocation authorization. Tool images, MCP downloads and ACP artifacts use that same local file service. Avoid uploading a local file to Server just to fetch it back for the model.
- Preserve the distinction between a Workspace path and a managed file ID. Reuse existing [preview](../feat-063-session-preview-and-composer/design.md) and [Library](../feat-064-personal-agents/design.md) behavior, including Session filtering before pagination. A file remains downloadable after its producing Turn ends.
- Chat and Agent creation start with the selected machine, followed by the Agent Provider and model. Before the first Turn, the chat composer already has a machine even when it has no Session ID. Route new uploads through the existing authenticated Computer selection. Resolve the Talo alias to the account's managed Worker and wake it through the Server lifecycle gate if idle-sleeping. Preserve project bindings and Relay delivery to the selected product. Do not choose another machine based on availability.
- Default products include an embedded Worker. Its Manager uses the existing local file catalog, storage IDs, object keys and configured backends in place. No bulk file copy or reassignment is required. Access existing files only in the owning Computer view. A legacy Server without an embedded Worker is outside the deployed migration scope.
- Only the Project binding remains available while its owner is offline. Read details from the owning Worker. Deletion requires confirming the project has no files on its owner. If the owner is unavailable, keep the record intact and report unavailability. A missing Workspace directory alone does not block deletion.

### Goal and Loop

Move [definitions and scheduling](../feat-053-session-goal-loop/design.md) with the bound Session. The Agent API handles management queries and mutations, model actions, protected Skill resolution, revision checks, budget accounting, dispatch, cancellation and settlement. Tools call the local implementation. The automation page lists only Sessions on the selected machine. Filter by machine before pagination and before contacting any Worker. Built-in maintenance jobs retain their existing owners.

Keep first-run delays, fixed and model-decided schedules, pause and resume, missed-occurrence behavior, approval gates and manual takeover. A single Worker claims due work and checks queue priority before starting it. Preserve execution after clients disconnect. Do not reconstruct lost in-memory occurrences or dispatch twice following restart.

Server controls automatic sleep and on-demand wake exclusively for [managed Talo](../feat-054-managed-talo/design.md) Workers. Reuse Cloud eligibility and lifecycle checks. Only idle-sleeping instances qualify for wake. Replay completed command identities first. Before waking for Retry, verify the client-carried grant from the failed Turn as described in [056](../refactor-056-server-worker-boundary/design.md). The Worker makes the final admission decision against its own journal. Queue Add waits for Worker acknowledgement. A registration timeout leaves no message at Server to dispatch later. The Worker vetoes automatic sleep while its queue is nonempty, eligible work is due or settlement is pending. At sleep admission it reports the earliest wake deadline. Server uses that hint only while the node is idle-sleeping. A legacy schedule must be due before it can wake a sleeping owner for import.

An offline or manually stopped owner is unavailable. This includes a remote embedded node. Same-host embedded access stays local. Server never wakes unmanaged nodes, dispatches on behalf of an offline Worker, or stores missed work for reconnect.

## Compatibility and migration

The ownership decisions above replace the product-host placement in the [original file design](../archive/2026/feat-033-user-file-storage-model-input/design.md), [resource callback contract](../feat-042-distributed-agent-execution/contracts/control-plane-dependencies.md), Session automation and managed deployment designs for migrated operations. Their product behavior remains the acceptance baseline.

1. Inventory existing Session bindings, live queues, file references, scheduled work and in-flight commands. Identify a unique destination and supported API version before moving each resource. Keep the current owner authoritative until the move is verified. Resolve legacy routing through compatibility adapters without maintaining two business implementations.
2. Quiesce conflicting writes and dispatch at the old owner. Drain or explicitly hand off live work under existing admission guards. Transfer durable records with stable IDs, revisions, ownership, ancestry, deadlines and command identities. Verify referenced bytes, access boundaries and replay on the destination before switching routing.
3. Switch authority once per resource. Reject stale writers. On interruption, resume from verified state. Before cutover, rollback leaves the old owner authoritative. After new writes, reconcile them before reversing ownership. A timeout never authorizes a second writer or automatic rerouting.
4. Remove obsolete reverse calls only after supported library and remote paths use the new owner. Keep genuine control-plane operations, Relay delivery to the selected product and projection delivery. Existing clients must see the same request and response shapes, errors, event order and retry behavior.

## Verification and unresolved risks

Review each change with rename and moved-line detection. Confirm that the former business implementation has no second writable copy. Search remaining reverse RPC call sites and record the business reason for each one.

Run identical scenarios through the existing client surface against an embedded Worker and a standalone Worker with separate databases and filesystem roots. Compare results, persisted effects, events, denial cases and restart behavior. Exercise a sleeping managed instance separately. Count resource calls during successful local Tool execution with reverse product handlers unavailable. Keep required authentication and control-plane traffic active. A rejected or disabled Tool cannot demonstrate successful local execution.

Before switching a resource, resolve these compatibility risks with fixtures from the existing behavior.

- Test a first upload before Session creation and a machine with no existing Sessions. An unrelated offline or idle-sleeping node must receive no request. Foreign file references must never trigger access to another Worker.
- File availability follows the owning machine. Return the existing Worker-unavailable error when that machine is offline, including a remote personal Computer selected through Relay. Server must not read a second copy or bypass the Worker using storage credentials. Local files on the same embedded host retain current access. Verify disconnect and reconnect with both FS and S3-compatible storage.
- Exercise process loss during transfer, mixed versions, stale wake requests and concurrent admission. Preserve old IDs and prove that at most one owner can mutate each resource. If equivalent behavior requires a product decision, leave that operation on its current path until the decision is made.
