# Spec 056 cleanup plan 4 — Relay and local Agent architecture

[Design](design.md) · [Previous review](cleanup-plan3.md) · [PR #343](https://github.com/apilots/talos/pull/343) · [Review baseline 02260eed4](https://github.com/apilots/talos/commit/02260eed40977d48d0704ddcf2f662a65129e146)

**Status — complete (implemented and verified in PR #343: `c8caee1d7`, `52f0f0e44`, `32c5046d1`, `f3d5e353c`, `f56fa6e05`).** This plan covers the five architecture findings from the follow-up review. It tracks new work separately from the original 29 cleanup items. Prior acceptance decisions remain in their respective plans.

> **Maintainer-approved naming alignments (preserving all layering boundaries and acceptance criteria):** `HarnessRegistry` → `AgentRegistry` (aligned with `AgentRouter` / `AgentCoordinator`); `turn_orchestrator/` → `agent_harness/` with `DefaultAgentHarness<P>` as the sole production `AgentHarness` implementation behind `Arc<dyn AgentHarness>`; `RelayToHost::Request` → `RelayToHost::RequestHead` (symmetric with `HostToRelay::ResponseHead`); `agent_node.runner.control_plane_endpoint` → `connections_endpoint`.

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
            Registry["AgentRegistry · Local Agent inventory"]
            Engine["ExecutionEngine"]
            Orchestrator["agent_harness · DefaultAgentHarness (Arc&lt;dyn AgentHarness&gt;)"]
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

- [x] Race an old validation against replacement and renewal. A stale read cannot install a lease, cancel the replacement or extend the old deadline. Renewal keeps the valid socket alive. Expiry terminates it without waiting for the next poll. (`c8caee1d7`, `f56fa6e05`; `stale_read_cannot_install_lease_cancel_replacement_or_extend_deadline`, `restart_with_empty_live_leases_rejects_heartbeat_until_reregistered`, `renewal_extends_live_socket_deadline_without_reconnecting`, `expired_lease_terminates_socket_promptly_without_waiting_for_30s_poll`, `default_fallback_validation_interval_is_30_seconds`)
- [x] Exercise deletion, disablement, credential rotation, unregister and re-registration with active HTTP, SSE and Media streams. Verify cancellation, stream release and rejection of the old lease. Measure from committed revocation to server-side cancellation with a local target under 100 ms. (`c8caee1d7`; `all_revocation_transitions_cancel_active_http_sse_media_streams_under_100ms` — measured `disable: 0.002 ms`, `rotate: 0.002 ms`, `unregister: 0.002 ms`, `reregister: 0.002 ms`, `delete: 0.001 ms`)
- [x] With 100 idle WSS connections, measure periodic SQLite reads over multiple polling intervals after startup. Target at most 6 reads/s on average, approximately 3.3 at one read per connection every 30 seconds. Report heartbeat, renewal and request traffic separately. The original 200 reads/s is an estimate. (`c8caee1d7`; `idle_100_wss_connections_periodic_sqlite_reads_stay_within_budget` — measured `200 reads / 2 ticks = 100.00 reads/tick = 3.33 reads/s` at 30s production interval, with `0` periodic reads in 1.5s default window; separate traffic: `heartbeat_reads=1`, `renewal_reads=1`, `request_reads=2`)

### 1.3 — Remove circular ownership

[ConnectionsServer](../../talos-rs/crates/connections/talos-connections/src/http.rs) currently attaches a full Relay handle to the Directory after construction. Inject a read-only connection status handle backed by shared presence state. The handle must have no owning reference back to the Relay or Directory.

- [x] Construction requires a valid status source. Remove the `OnceLock<RelayServer>` attachment and silent uninitialized offline result. (`c8caee1d7`; shared `RelayPresence` in `talos-relay-server/src/presence.rs` injected into both `ConnectionsDirectory::new` and `RelayServer::with_presence`)
- [x] Connect, replace, disconnect and revoke a socket. Closing an older socket preserves the replacement's status. After shutdown and dropping server handles, weak references to both owners expire. (`c8caee1d7`; `replacing_and_closing_older_socket_preserves_replacement_presence_and_drops_cleanly`, `circular_ownership_removed_weak_directory_and_relay_expire_after_shutdown`)

### 1.4 — Make the public edge authoritative for browser origins

Configure `ConnectionsConfig.allowed_origins` with an empty default that grants no cross-origin browser access. Apply the edge policy after removing upstream CORS grants from relayed product responses. Review the [direct HTTP router](../../talos-rs/crates/gateway/http/src/server/mod.rs) separately. Retain authentication, owner checks, WebSocket Origin checks and Preview isolation.

- [x] Verify same-origin, allowed and denied cross-origin requests, including preflights and an upstream wildcard response. Authenticated native clients without Origin still work. (`c8caee1d7`, `f56fa6e05`; `default_empty_allowed_origins_denies_cross_origin_and_strips_upstream_wildcard`, `configured_allowed_origins_normalize_echo_exact_origin_and_enforce_ws_policies`, `18_computer_workspace/11_product_ui`)
- [x] Test Desktop WebSocket and Host WSS origin policies separately. A Preview subdomain serves only scoped resources. Direct self-hosted HTTP and SSE remain usable. (`c8caee1d7`; `host_wss_rejects_unexpected_browser_origin_while_allowing_native_without_origin`, `cors_allows_cross_origin_connections_requests_while_preserving_preview_isolation`, `test_direct_self_hosted_http_and_sse_remain_usable`)

## Phase 2 — Separate route registration from product bodies

### 2.1 — Negotiate capabilities before changing the wire format

The [Relay protocol](../../talos-rs/crates/gateway/app-protocol/src/relay.rs) already checks a fixed version in Hello and Ready. Its strict decoders can reject additional fields. Define a compatible handshake or an explicit version transition, with a supported range, required capabilities and an agreed feature set.

- [x] Exercise old and new Host and Relay combinations in both upgrade orders. Compatible peers use only agreed capabilities. Unsupported versions or missing required features produce a diagnostic error without exposing credentials or entering a reconnect loop. (`52f0f0e44`; `legacy_v1_hello_and_ready_wire_envelopes_round_trip_and_negotiate`, `handshake_negotiation_rejects_disjoint_versions_and_missing_required_capabilities`, `v1_host_and_v2_relay_negotiate_v1_without_route_registration_capability`, `v2_host_and_v2_relay_negotiate_route_registration_and_reject_mismatches_without_leaking_tokens`, `handshake_matrix_v1_and_v2_upgrade_orders_negotiate_only_agreed_capabilities`, `handshake_version_and_capability_mismatch_are_non_retryable_and_never_expose_tokens`; aligned `RelayToHost::RequestHead` / `HostToRelay::ResponseHead`)

### 2.2–2.3 — Stream responses and register routes before returning success

Prefer a typed routing field on the existing WSS [ResponseHead](../../talos-rs/crates/app/talos-base/src/relay_host/request.rs). The Host adapter derives it from the typed result. Relay carries it on the matching request stream. Connections validates and registers the route before releasing a successful response to the client. Keep internal metadata out of public HTTP headers.

| Operation | Host responsibility | Connections responsibility |
| --- | --- | --- |
| MCP authentication start | Supply the OAuth state digest and expiry | Bind the callback to the authenticated owner and Computer |
| Desktop open | Supply the ticket digest, media stream ID and expiry | Register a single-use route and check owner and stream on consumption |
| File preview prepare | Generate the resource URL from a trusted Preview origin and `PreviewSubdomainRoute` | Supply the trusted origin and enforce isolated resource routing |

Derive owner and Computer from the authorized request and current lease. Reject stale or mismatched registrations. Keep final Desktop ticket authorization and OAuth token exchange on the Host.

- [x] Cover direct HTTP and typed dispatch through both Server and Desktop Hosts. A callback or media open immediately after a successful response finds its route. Registration failure returns an error before success is visible. (`52f0f0e44`; `server_and_desktop_hosts_register_routes_and_handle_preview_with_and_without_origin`, `route_registration_failure_aborts_response_before_2xx_is_released`, `route_registration_failure_returns_error_before_2xx_and_restart_invalidates_routes`)
- [x] Remove the [edge response interception](../../talos-rs/crates/connections/talos-connections/src/http_edge.rs), its three DTO decoders, product body buffering and the `x-talos-product-operation` producers and consumers once the supported peers use the new contract. (`52f0f0e44`; `0` hits for `x-talos-product-operation` across repo and `0` product DTO decoders in `http_edge.rs`)
- [x] Verify byte-for-byte product body delivery, streaming before completion, bounded backpressure and cancellation. Test Preview with and without a configured origin. Full end-to-end encryption remains separate work. (`52f0f0e44`; `relay_streams_product_body_untouched_before_completion_with_backpressure_and_cancellation`, `server_and_desktop_hosts_register_routes_and_handle_preview_with_and_without_origin`)

### 2.4 — Keep transient routing bounded

Retain [in-memory tickets](../../talos-rs/crates/connections/talos-connections/src/tickets.rs) per Spec 056. Keep 256 entries per route type as the initial default, make limits configurable and add owner or Computer quotas. Preserve the 30-second Desktop and 600-second OAuth ceilings.

- [x] Concurrent consumers yield exactly one success. Wrong owners, mismatched streams, duplicate conflicting registrations, expired routes and replay fail. Revocation and restart invalidate outstanding entries. (`52f0f0e44`; `ticket_router_defaults_preserve_256_cap_and_ttl_ceilings`, `ticket_router_remember_digest_rejects_malformed_expired_and_duplicate_conflicting`, `ticket_router_atomic_single_use_concurrent_consume_wrong_owner_stream_and_replay_fail`, `route_registration_failure_returns_error_before_2xx_and_restart_invalidates_routes`)
- [x] Exhaust one quota and verify unrelated owners retain their allocation. Expired entries release capacity. Persist no raw tickets, OAuth state or business payloads. (`52f0f0e44`; `TicketRouterLimits` default `256` / `32` per owner / `32` per Computer; `ticket_router_enforces_per_owner_and_computer_quotas_without_starving_others_and_releases_expired`)

## Phase 3 — Simplify local orchestration in place

### 3.1 — Preserve Agent registration, routing and Session binding

Keep [runtime registration](../../talos-rs/crates/app/talos-base/src/application_runtime.rs), [AgentRouter](../../talos-rs/crates/orchestration/service/src/coordinator/router.rs), [AgentRegistry](../../talos-rs/crates/orchestration/service/src/coordinator/registry.rs) (renamed from `HarnessRegistry` per maintainer alignment) and [binding validation](../../talos-rs/crates/orchestration/service/src/coordinator/coordinator.rs). Review each forwarding method for authorization, validation and lifecycle work before inlining it. Keep Provider-specific selection behind the factory.

- [x] Startup registers local definitions and the configured default binding. Create, update, disable and delete refresh eligibility immediately. TUI and CLI refresh only their in-memory inventory and preserve Desktop reservations. (`32c5046d1`; `coordinator::registry::tests::*`, `service::facade::tests::agent_catalog_tests::*`, `agent_inventory_isolation_tests::*`)
- [x] Test explicit Agent selection with its Computer, policy selection by trusted source and user, and fixed-conversation constraints. Missing bindings, disabled Agents and unavailable Providers fail without silently selecting another Agent. (`32c5046d1`; `coordinator::router::tests::policy_router_selects_by_trusted_source_and_user_without_fallback`, `coordinator::coordinator::tests::local_eligibility_validates_agent_computer_and_session_bindings`)
- [x] Change the default after creating a Session. Subsequent Turns, input, interruption and maintenance use the saved Agent binding. Reject mismatched Agent or Workspace identity. Preserve authorized historical reads after retirement. (`32c5046d1`; `coordinator::coordinator::tests::changing_default_binding_keeps_saved_binding_and_historical_reads_survive_retirement`, `tests::agent_retry_tests::deleted_agent_keeps_history_until_owner_deletes_the_session`)

### 3.2 — Review both Harness implementations before merging adapters

Compare [ExecutionEngine](../../talos-rs/crates/orchestration/service/src/execution/state.rs) with the sole production [Provider-facing DefaultAgentHarness](../../talos-rs/crates/orchestration/service/src/agent_harness/port.rs) (renamed from `turn_orchestrator/` per maintainer alignment) method by method. Keep product workflows in `turn/`, local admission and resource gates in `execution/`, durable Provider orchestration in `agent_harness/` and committed replay in `timeline/`. Consolidate proven duplicate conversions, wrappers and fixtures.

- [x] Record the remaining owner of each removed check, cancellation path and resource guard. Preserve the [Service–Harness commit order](design.md#business-layering-and-serviceharness-commit-boundary). (`32c5046d1`; owner table recorded below; removed `impl AgentHarness for LocalAgentHarness`, leaving `DefaultAgentHarness<P>` as the sole production `AgentHarness` implementation behind `Arc<dyn AgentHarness>`)
- [x] Test duplicate submission and live input, failed admission, cancellation, retry, Clear, Fork and crash recovery. No Provider delivery precedes durable admission. No subscriber sees an uncommitted event. Replay preserves cursors and settlement occurs once. (`32c5046d1`; `agent_harness::*` + `execution::*` 83/83 PASS, `talos-base` `agent_retry_tests` + `dream_memory_maintenance` PASS)

### 3.3 — Clarify Workspace and runtime dependencies

Trace [Workspace access](../../talos-rs/crates/orchestration/service/src/workspace/manager.rs), [Manager](../../talos-rs/crates/orchestration/service/src/manager/mod.rs), [runtime startup](../../talos-rs/crates/orchestration/service/src/runtime/startup.rs) and [Provider construction](../../talos-rs/crates/orchestration/service/src/runtime/definition_factory.rs). Isolate filesystem and worktree operations within the existing crate. Keep user authorization, Workspace ownership, Session binding and Memory policy in Service.

- [x] Show the before-and-after module dependencies. Exercise authorized and foreign Workspace access, worktree lifecycle and Provider startup and shutdown. Avoid new reverse dependencies and duplicate DTOs. (`32c5046d1`; before/after dependency graph recorded below eliminating all 3 `workspace <-> manager`, `workspace <-> runtime`, and `manager <-> runtime` cycles inside `talos-service`; `workspace::*` + `manager::definitions::*` + `runtime::startup::*` 83/83 PASS)

## Deferred decisions

**Independent crate extraction is deferred.** Keep `workspace/`, `runtime/`, `manager/` and `coordinator/` inside `talos-service`. Do not create `talos-workspace` or `talos-runtime`, restore `talos-coordinator` or target a 15k-line ceiling. Reconsider extraction through a separate design once a concrete consumer, stable API and acyclic dependency graph are demonstrated.

Defer distributed ticket storage and multi-instance Relay to a separate design covering socket ownership, cross-instance forwarding, lease revocation, atomic consumption and failure recovery. A shared ticket map alone cannot route traffic to the instance holding the WSS connection.

## Verification and closure

### Implementing commits

- `c8caee1d7` — Phase 1 (`1.1–1.4`): read-only lease revalidation, independent expiry + 30s fallback, `RelayPresence` cycle removal, authoritative `ConnectionsConfig.allowed_origins` edge policy.
- `52f0f0e44` — Phase 2 (`2.1–2.4`): Relay v1–v2 capability negotiation, symmetric `RequestHead` / `ResponseHead`, typed `RelayRouteRegistration` & `RelayPreviewOrigin`, removal of `http_edge.rs` product DTO decoding & `x-talos-product-operation`, bounded `TicketRouterLimits` with owner/Computer quotas.
- `32c5046d1` — Phase 3 (`3.1–3.3`): `AgentRegistry`, sole production `DefaultAgentHarness<P>` in `agent_harness/`, removal of `impl AgentHarness for LocalAgentHarness`, deduplication and acyclic `workspace` / `manager` / `runtime` dependency graph inside `talos-service`.
- `f3d5e353c` — Repository-wide naming convergence (`control_plane_endpoint` → `connections_endpoint`, legacy `control_plane` / `product_` / `managed_server` cleanup).
- `f56fa6e05` — Require live lease in `ConnectionsDirectory::heartbeat()` on restart; pass `TALOS_CONNECTIONS_ALLOWED_ORIGINS` in `ui.py` and rebind restarted node handle in `oauth.py`.

### Phase 3.2 remaining owner matrix

| Removed duplicate check / wrapper / guard | Previous duplicate location | Single remaining owner |
| --- | --- | --- |
| `LocalAgentHarness` & `impl AgentHarness for LocalAgentHarness` | `execution/state.rs` | `DefaultAgentHarness<P>` (`agent_harness/port.rs`, behind `create_agent_harness` -> `Arc<dyn AgentHarness>`) + direct typed methods on `ExecutionEngine` (`execution/state.rs`) |
| Duplicate `idle_cursor` / `is_cleared_successor_of` / `ensure_matches` pre-check on live `clear`/`retire`/`close` | `ExecutionEngine::maintain_session` | `DefaultAgentHarness<P>::prepare_idle_maintenance` (`agent_harness/{port.rs, maintenance.rs}`); retired-Agent fallback retains `cursor.ensure_matches` in `ExecutionEngine::maintain_session` |
| Duplicate `resolve_session` & second `saved_session` lookup on read paths | `agent_harness/port.rs` | `DefaultAgentHarness<P>::read_scope` + `SqliteExecutionStore::{read_events, read_payload, saved_session}` |
| Duplicate `ensure_active()` pre-check in `submit_turn_input` & `form_dream_memory_typed` | `execution/state.rs` | `ExecutionEngine::admit_input` & `ExecutionEngine::validate_local_session` |
| Duplicate `LocalAgentHarness::session` / `management_session` & `local_harness` / `test_harness` wrappers | `execution/{state.rs, engine.rs}`, `agent.rs`, `runtime/startup.rs` | `ExecutionEngine::validate_local_session` & `Coordinator` -> `LocalTarget::Engine` -> `ExecutionEngine` typed methods |

### Phase 3.3 before-and-after module dependencies (`talos-service/src/`)

- **Before**: `workspace -> manager`, `workspace -> runtime`, `manager -> runtime` (3 bidirectional cycles with `manager -> workspace` and `runtime -> {workspace, manager}`).
- **After**: strictly acyclic DAG inside `talos-service` — `workspace -> []`, `agent_harness -> []`, `execution -> [workspace]`, `coordinator -> [execution]`, `manager -> [workspace]`, `runtime -> [agent_harness, coordinator, execution, manager, workspace]`, `timeline -> [coordinator]`, `turn -> [coordinator, timeline]`.

### Executed verification & skipped checks (isolated `TALOS_HOME`, `NO_PROXY=127.0.0.1,localhost`)

- **Rust workspace & feature matrices**: full `just test` **2,637/2,637** (`talos-connections` 30/30 after `f56fa6e05`), `talos-base` `--features server` (111/111), `--features "server,relay-client"` (146/146), `--no-default-features` (96/96).
- **Static & contract gates**: `just deps-check` (`cargo machete` + `check_product_dependencies.py`), `just gen-app-protocol` x2 (0 diff on 2nd run), `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `pnpm --dir talos-app ci:frontend-app`, `talos-e2e/tests` (54/54), `browser-runtime` (35/35), `python3 scripts/check_spec_registry.py`.
- **Live E2E scenarios (20/20 PASS)**: `08_tui` (3/3), `09_app_server/{desktop_recovery, computer_deletion, smoke_e2e}` (3/3), `17_multi_computer` (8/8), `18_computer_workspace/{01_registration, 06_workspace, 11_product_ui, 13_local_without_cloud}` (4/4), `22_workspace_resources` (2/2).
- **Partially run / skipped checks**: `18_computer_workspace/10_oauth` verified subcases 1–4 (outbound loopback, remote grant via public relay, single-use public callback & secret isolation, real MCP tool + restart) in live E2E; subcase 5's stale process handle in `oauth.py` was fixed in `f56fa6e05` (`py_compile` + `54/54` E2E unit tests pass; the full 10-minute real-time expiry wait at `oauth.py:141` was not re-run locally). `21_resource_preview` (`missing_soffice` on macOS) and full Linux CI matrix run on GitHub Actions.
