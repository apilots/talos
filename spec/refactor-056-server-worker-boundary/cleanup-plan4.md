# Spec 056 cleanup plan 4 — Relay and local Agent architecture

[Design](design.md) · [Previous review](cleanup-plan3.md) · [PR #343](https://github.com/apilots/talos/pull/343) · [Review baseline 02260eed4](https://github.com/apilots/talos/commit/02260eed40977d48d0704ddcf2f662a65129e146)

**Status — proposed, pending implementation and verification.** This plan covers the five architecture findings from the follow-up review. It tracks new work separately from the original 29 cleanup items. Prior acceptance decisions remain in their respective plans.

## Target architecture and layering principles

**Every phase must preserve this architecture.** Connections routes a request to an authorized Computer. On that Computer, the Coordinator registers local Agents, resolves a new Session's Agent and dispatches subsequent Turns to its saved binding. Removing remote Worker registration leaves all three local responsibilities intact.

The diagram shows responsibilities and runtime flow. The Host opens the outbound WSS connection. Requests and responses travel both ways over that connection.

```mermaid
flowchart TB
    subgraph Cloud["talos-connections"]
        Directory["Auth · Computer directory · Leases · Ticket routes"]
        Relay["talos-relay-server · HTTP, SSE and Media transport"]
        Relay -->|RelayAuthority| Directory
    end
    subgraph Host["talos-server / app-server"]
        Gateway["Gateway / Relay Host adapter"]
        subgraph Service["talos-service"]
            Product["Access · Agent · Session · Project · Turn"]
            Coordinator["Coordinator"]
            Router["AgentRouter"]
            Registry["HarnessRegistry · Local Agent inventory"]
            Engine["ExecutionEngine"]
            Orchestrator["TurnOrchestrator"]
            Timeline["Timeline · Replay and subscriptions"]
            Product --> Coordinator
            Coordinator -->|Register and refresh local Agents| Registry
            Coordinator -->|New Session selection| Router
            Router -->|Check eligibility| Registry
            Coordinator -->|Validate saved binding| Registry
            Registry -->|Resolve local Harness| Engine
            Engine --> Orchestrator
            Orchestrator -->|Committed events only| Timeline
        end
        Gateway --> Product
        Router --> Policy["talos-router · Binding policy"]
        Orchestrator -->|Admission, events, checkpoints and settlement| Store["talos-store · SQLite and JSONL"]
        Timeline -->|Read committed history| Store
        Orchestrator -->|After durable admission| Agent["talos-agent · Stateless AgentHarness · Kernel / ACP / tools / MCP"]
        Agent -->|Execution events| Orchestrator
    end
    Gateway <-->|Host-initiated WSS| Relay
```

| Owner | Required boundary |
| --- | --- |
| Connections | Authenticate the account, authorize the selected Computer and own leases, revocation and transient routes. Keep business records and Agent selection on the Computer. |
| Relay Server | Own live sockets, stream correlation, bounded flow control and cancellation. Use `RelayAuthority` for policy. Keep product DTOs and business persistence outside transport. |
| Gateway and Host adapter | Validate transport input and delegated identity, translate typed results into routing metadata and invoke the same services for direct and relayed access. Standalone operation must work without Connections. |
| Service and Coordinator | Own authorization, Agent inventory, binding, execution admission, recovery and durable business transactions. Preserve the existing `talos-router` policy crate and the in-service Coordinator. |
| Store and Agent | Keep local SQLite and JSONL in the unified Store and file objects behind the existing file storage layer. Agent and Provider code owns in-memory execution and cancellation with no dependency on SQLite, `sqlx` or `talos-store`. |

## Implementation order and objectives

| Order | Priority | Objective | Dependency |
| --- | --- | --- | --- |
| 1.1–1.2 | P1 | Separate lease installation from validation and reduce idle database traffic | Verify expiry and revocation before reducing polling |
| 1.3 | P1 | Remove the Directory and Relay ownership cycle | Reuse the lifecycle tests from 1.2 |
| 1.4 | P1 | Apply a consistent public origin policy | Can proceed independently |
| 2.1 | P2 | Negotiate Relay protocol versions and capabilities | Land before sending new metadata |
| 2.2–2.3 | P1 | Register routes without decoding product response bodies | Verify both Host adapters before removing the legacy path |
| 2.4 | P2 | Bound transient routes and enforce single use | Validate registration and consumption together |
| 3.1–3.3 | P2 | Simplify local orchestration within existing crates | Establish behavior tests before removing adapters |

## Phase 1 — Lease lifecycle and edge policy

### 1.1–1.2 — Make revalidation read-only and enforce expiry independently

The [socket loop](../../talos-rs/crates/gateway/relay-server/src/socket.rs) calls both authentication and authorization every second. [Lease authentication](../../talos-rs/crates/connections/talos-connections/src/directory.rs) can also install a live lease. Restrict installation to serialized lifecycle transitions. Use a read-only check for periodic validation, [HTTP and Preview](../../talos-rs/crates/gateway/relay-server/src/forward.rs) and [Media](../../talos-rs/crates/gateway/relay-server/src/media.rs). Preserve caller authorization on every request.

Track the current lease deadline independently of the 30-second fallback check. The current lease lasts up to 90 seconds, capped by credential expiry. A 15-second heartbeat reports health. Only successful renewal extends the deadline. Keep active cancellation for revocation and lease replacement.

**Acceptance criteria**

- [ ] Race an old validation against replacement and renewal. A stale read cannot install a lease, cancel the replacement or extend the old deadline. Renewal keeps the valid socket alive. Expiry terminates it without waiting for the next poll.
- [ ] Exercise deletion, disablement, credential rotation, unregister and re-registration with active HTTP, SSE and Media streams. Verify cancellation, stream release and rejection of the old lease. Measure from committed revocation to server-side cancellation with a local target under 100 ms.
- [ ] With 100 idle WSS connections, measure periodic SQLite reads over multiple polling intervals after startup. Target at most 6 reads/s on average, approximately 3.3 at one read per connection every 30 seconds. Report heartbeat, renewal and request traffic separately. The original 200 reads/s is an estimate.

### 1.3 — Remove circular ownership

[ConnectionsServer](../../talos-rs/crates/connections/talos-connections/src/http.rs) currently attaches a full Relay handle to the Directory after construction. Inject a read-only connection status handle backed by shared presence state. The handle must have no owning reference back to the Relay or Directory.

- [ ] Construction requires a valid status source. Remove the `OnceLock<RelayServer>` attachment and silent uninitialized offline result.
- [ ] Connect, replace, disconnect and revoke a socket. Closing an older socket preserves the replacement's status. After shutdown and dropping server handles, weak references to both owners expire.

### 1.4 — Make the public edge authoritative for browser origins

Configure `ConnectionsConfig.allowed_origins` with an empty default that grants no cross-origin browser access. Apply the edge policy after removing upstream CORS grants from relayed product responses. Review the [direct HTTP router](../../talos-rs/crates/gateway/http/src/server/mod.rs) separately. Retain authentication, owner checks, WebSocket Origin checks and Preview isolation.

- [ ] Verify same-origin, allowed and denied cross-origin requests, including preflights and an upstream wildcard response. Authenticated native clients without Origin still work.
- [ ] Test Desktop WebSocket and Host WSS origin policies separately. A Preview subdomain serves only scoped resources. Direct self-hosted HTTP and SSE remain usable.

## Phase 2 — Separate route registration from product bodies

### 2.1 — Negotiate capabilities before changing the wire format

The [Relay protocol](../../talos-rs/crates/gateway/app-protocol/src/relay.rs) already checks a fixed version in Hello and Ready. Its strict decoders can reject additional fields. Define a compatible handshake or an explicit version transition, with a supported range, required capabilities and an agreed feature set.

- [ ] Exercise old and new Host and Relay combinations in both upgrade orders. Compatible peers use only agreed capabilities. Unsupported versions or missing required features produce a diagnostic error without exposing credentials or entering a reconnect loop.

### 2.2–2.3 — Stream responses and register routes before returning success

Prefer a typed routing field on the existing WSS [ResponseHead](../../talos-rs/crates/app/talos-base/src/relay_host/request.rs). The Host adapter derives it from the typed result. Relay carries it on the matching request stream. Connections validates and registers the route before releasing a successful response to the client. Keep internal metadata out of public HTTP headers.

| Operation | Host responsibility | Connections responsibility |
| --- | --- | --- |
| MCP authentication start | Supply the OAuth state digest and expiry | Bind the callback to the authenticated owner and Computer |
| Desktop open | Supply the ticket digest, media stream ID and expiry | Register a single-use route and check owner and stream on consumption |
| File preview prepare | Generate the resource URL from a trusted Preview origin and `PreviewSubdomainRoute` | Supply the trusted origin and enforce isolated resource routing |

Derive owner and Computer from the authorized request and current lease. Reject stale or mismatched registrations. Keep final Desktop ticket authorization and OAuth token exchange on the Host.

- [ ] Cover direct HTTP and typed dispatch through both Server and Desktop Hosts. A callback or media open immediately after a successful response finds its route. Registration failure returns an error before success is visible.
- [ ] Remove the [edge response interception](../../talos-rs/crates/connections/talos-connections/src/http_edge.rs), its three DTO decoders, product body buffering and the `x-talos-product-operation` producers and consumers once the supported peers use the new contract.
- [ ] Verify byte-for-byte product body delivery, streaming before completion, bounded backpressure and cancellation. Test Preview with and without a configured origin. Full end-to-end encryption remains separate work.

### 2.4 — Keep transient routing bounded

Retain [in-memory tickets](../../talos-rs/crates/connections/talos-connections/src/tickets.rs) per Spec 056. Keep 256 entries per route type as the initial default, make limits configurable and add owner or Computer quotas. Preserve the 30-second Desktop and 600-second OAuth ceilings.

- [ ] Concurrent consumers yield exactly one success. Wrong owners, mismatched streams, duplicate conflicting registrations, expired routes and replay fail. Revocation and restart invalidate outstanding entries.
- [ ] Exhaust one quota and verify unrelated owners retain their allocation. Expired entries release capacity. Persist no raw tickets, OAuth state or business payloads.

## Phase 3 — Simplify local orchestration in place

### 3.1 — Preserve Agent registration, routing and Session binding

Keep [runtime registration](../../talos-rs/crates/app/talos-base/src/application_runtime.rs), [AgentRouter](../../talos-rs/crates/orchestration/service/src/coordinator/router.rs), [HarnessRegistry](../../talos-rs/crates/orchestration/service/src/coordinator/registry.rs) and [binding validation](../../talos-rs/crates/orchestration/service/src/coordinator/coordinator.rs). Review each forwarding method for authorization, validation and lifecycle work before inlining it. Keep Provider-specific selection behind the factory.

- [ ] Startup registers local definitions and the configured default binding. Create, update, disable and delete refresh eligibility immediately. TUI and CLI refresh only their in-memory inventory and preserve Desktop reservations.
- [ ] Test explicit Agent selection with its Computer, policy selection by trusted source and user, and fixed-conversation constraints. Missing bindings, disabled Agents and unavailable Providers fail without silently selecting another Agent.
- [ ] Change the default after creating a Session. Subsequent Turns, input, interruption and maintenance use the saved Agent binding. Reject mismatched Agent or Workspace identity. Preserve authorized historical reads after retirement.

### 3.2 — Review both Harness implementations before merging adapters

Compare [LocalAgentHarness](../../talos-rs/crates/orchestration/service/src/execution/state.rs) with the [Provider-facing Harness](../../talos-rs/crates/orchestration/service/src/turn_orchestrator/port.rs) method by method. Keep product workflows in `turn/`, local admission and resource gates in `execution/`, durable Provider orchestration in `turn_orchestrator/` and committed replay in `timeline/`. Consolidate proven duplicate conversions, wrappers and fixtures.

- [ ] Record the remaining owner of each removed check, cancellation path and resource guard. Preserve the [Service–Harness commit order](design.md#business-layering-and-serviceharness-commit-boundary).
- [ ] Test duplicate submission and live input, failed admission, cancellation, retry, Clear, Fork and crash recovery. No Provider delivery precedes durable admission. No subscriber sees an uncommitted event. Replay preserves cursors and settlement occurs once.

### 3.3 — Clarify Workspace and runtime dependencies

Trace [Workspace access](../../talos-rs/crates/orchestration/service/src/workspace/manager.rs), [Manager](../../talos-rs/crates/orchestration/service/src/manager/mod.rs), [runtime startup](../../talos-rs/crates/orchestration/service/src/runtime/startup.rs) and [Provider construction](../../talos-rs/crates/orchestration/service/src/runtime/definition_factory.rs). Isolate filesystem and worktree operations within the existing crate. Keep user authorization, Workspace ownership, Session binding and Memory policy in Service.

- [ ] Show the before-and-after module dependencies. Exercise authorized and foreign Workspace access, worktree lifecycle and Provider startup and shutdown. Avoid new reverse dependencies and duplicate DTOs.

## Deferred decisions

**Independent crate extraction is deferred.** Keep `workspace/`, `runtime/`, `manager/` and `coordinator/` inside `talos-service`. Do not create `talos-workspace` or `talos-runtime`, restore `talos-coordinator` or target a 15k-line ceiling. Reconsider extraction through a separate design once a concrete consumer, stable API and acyclic dependency graph are demonstrated.

Defer distributed ticket storage and multi-instance Relay to a separate design covering socket ownership, cross-instance forwarding, lease revocation, atomic consumption and failure recovery. A shared ticket map alone cannot route traffic to the instance holding the WSS connection.

## Verification and closure

For each implementation change, use an isolated `TALOS_HOME`, run `just test -p <package>` for affected Rust packages and `just deps-check` for the [product boundaries](../../scripts/check_product_dependencies.py). Regenerate and verify affected protocol artifacts when the contract changes. Run the relevant multi-Computer, Desktop and TUI scenarios.

Before checking an item, link its implementing commit, tests and measurements, record skipped checks and verify the target architecture above. Leave unverified criteria open.
