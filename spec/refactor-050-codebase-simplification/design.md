# Refactor 050 · Codebase simplification and coverage ownership

**Status** Draft · **Spec ID** `refactor-050` · [Plan](execution-plan.md) · [Repository plan](../../PLAN.md) · [PR #271](https://github.com/apilots/talos/pull/271)

## Decision

Keep product behavior, all supported clients, existing coverage and the 62 workspace
members. Reduce handwritten translation and repeated execution of the same business
scenario. A layer owns the facts it can independently observe. Two suites can
mention the same Turn and still catch entirely different failures.

Against main `92e4895f3`, the branch saves 9,109 of 204,332 test lines.
The original 50,000–70,000 and 30%–35% targets both remain open. Keep #271
Draft. The [measured ledger](execution-plan.md#worker-protocol-cutover) includes
new support code and distinguishes total savings from path reclassification.

## Architecture and reuse

Server uses the Worker Agent API through an in-process library or RPC. For a
Turn, Worker resolves `AgentRouter.harness(agentId)`, then `AgentHarness.start`
validates context, admits the command and prepares its journal. The provider
creates or resumes a Session with `AgentProvider.session`. `AgentSession.turn`
drives the Kernel model and tool loop. Standard events and settlement return
through the same boundary. Server projects these facts for product reads.
Personal Agent management remains on its authorized Worker API.

- Common owns lightweight `agent-pb` bindings, Skill prompt contracts and
  the shared phase and selection request. Action owns catalog policy, Skill
  loading and tool execution. Prompt consumes a read-only catalog. Its real
  Action dependencies are test-only.
- The Gateway SDK is a protocol client. Channel adapters own reception and
  access policy. Server composition owns the bridge to the product Service.
  Telegram polling and webhooks share message processing.
- Agent client interoperability tests depend on the Harness through a test
  feature. Service and Upgrade consume Store fixtures through a test feature.
  No test imports another crate's private source files on these paths.

| Owner | Reuse | Retain locally |
| --- | --- | --- |
| Worker protocol | Feed the same descriptor set into the existing prost and tonic build. Use generated messages and service methods for compatible shapes and both direct gRPC and reverse Connect. | Authentication, capability selection, deadlines, presence, streaming, error meaning and control reservations. Preserve defaulting for ReasoningReplay and rejection for invalid NodeMode. |
| Public objects | Use `proto/common` and compose existing public leaves. Keep `agent-pb` lightweight with optional `grpc`. `talos-types` can expose compatible leaves and add domain behavior. | Validate typed IDs, dates, paths, required fields, tagged unions and public JSON, Schema and TS representations. Keep secrets, internal leases, handles and database rows private. |
| Product API | `gateway_api_manifest!` owns method identities, request and response types, wire names and binding metadata. Aim for one or two declarations plus the implementation per ordinary method. | Gateway, App Server, SDK and Embedded SDK select dispatch, local execution, control-plane behavior and rejection. HTTP owns status codes, body extraction, multipart and SSE. |
| Product state | Reuse typed records, canonical events, production projections, SQLite and existing SDK calls at the layer already using them. | Store owns durability. Service owns actor decisions and orchestration. Worker owns execution. Clients own rendering, interruption and reconnect state. |
| Tests | Use existing test frameworks to run named cases over the same business operations. Use independent expected values, distinct mutable state and real adapters. | Keep fault timing, ordering, error details, negative side effects, logs and artifact capture. Never compute expected wire output with the serializer under test. |

T1.5 covers every unary Worker environment operation. `TalosServerService`
provides `SubmitRequest` for 52 commands across seven domains and a separate
server stream for `WorktreeOperation` progress. Both use `RequestHeader`.
The same descriptors supply library signatures, direct gRPC calls and reverse
Connect dispatch. Configuration reservations and lease cancellation apply
to both local and remote execution. Automation and subagent control retain
their Worker-to-Server authority. Harness owns its execution streams.

Server and Worker must deploy together. Old handshake tags are reserved.
Reject malformed handshakes and workers with no recognized capability before
replacing the live publication. Never infer full access from an empty list.
There is no legacy RPC service, dual decoder or version fallback.

Prefer direct
reuse over another registry or custom generator. Preserve the provider transport
boundary at `ModelHttpRequest::send_accepted`. Do not merge crates, remove core
SPI traits, add upward dependencies or weaken product dependency checks. Preserve
Web feature boundaries and the existing SQLite and workspace migration paths.
Ship affected producers, clients and generated artifacts together.

## Workflow reuse

Each entry below follows a business action to its observable effects. Links point
to representative evidence at `932995de9`. They identify independent checks,
including ones that use test doubles. A process, UI or transport is credited
only for what its assertions actually observe. A missing observation blocks
substitution. It does not imply the repository lacks that test everywhere.

- **Transfer** means a narrower assertion can move after the receiving path
  exercises all original inputs and makes the result independently observable.
- **Share execution** means multiple cases can call the same existing operation
  within one layer. Each case keeps its own outcome and failure diagnostics.
- **Keep** means no additional reduction is supported by the reviewed evidence.
  This includes flows that already use a common implementation.

### 1. Install a Plugin, authorize MCP, rotate credentials and remove it

- **Plugin and MCP** own [credential stripping and repair](../../talos-rs/crates/action/plugin/src/lifecycle_tests.rs#L209),
  [draining an active connection](../../talos-rs/crates/action/mcp/src/lifecycle_tests.rs#L112) and
  [stale tool bindings, pagination and process identity](../../talos-rs/crates/action/tools/src/mcp/mcp_tests.rs#L204).
- **Application and Gateway** own [OAuth callback and refresh races](../../talos-rs/crates/app/talos-base/src/mcp_oauth_tests.rs#L172),
  [credential changes](../../talos-rs/crates/app/talos-base/src/mcp_credentials_tests.rs#L252) and [HTTP import, read and clear](../../talos-rs/crates/gateway/http/src/server/tests/handlers.rs#L603).
  An available tool alone cannot establish that an old credential was cleared.
- **App Server and release** check [installed metadata and enablement](../../talos-rs/apps/app-server-test-client/src/mcp_e2e.rs#L89),
  [Skill visibility](../../talos-rs/apps/app-server-test-client/src/skills_e2e.rs#L94), actual tool use and
  [private Worker installation across restart and offline operation](../../talos-e2e/scripts/computer_workspace/plugins.py#L54).
- **Share execution P3** for inspect, toggle and read-back in the application
  and separately in the App Server client. Keep the two runtimes, credential
  side effects, browser actions, stable identities, progress logs and artifacts.

### 2. Start a Turn, deliver input once, lose the stream and interrupt

- **Worker** distinguishes [foreign interruption](../../talos-rs/crates/orchestration/agent-client/src/rpc_tests.rs#L352),
  [lease loss under backpressure](../../talos-rs/crates/orchestration/agent/src/rpc_backpressure_tests.rs#L70), disconnect
  without revocation, unconfirmed cleanup and [committed replay](../../talos-rs/crates/app/talos-worker/src/harness_replay_tests.rs#L7).
  [Reverse Connect](../../talos-rs/crates/orchestration/agent-client/src/rpc_connect_tests.rs#L233) observes the transport cursor.
- **Service and Store** own [durable delivery after caller abort](../../talos-rs/crates/orchestration/service/src/turn/running_input_tests.rs#L52),
  same-ID replay, [one terminal fact and late Worker facts](../../talos-rs/crates/orchestration/store/src/session/agent_execution_cancellation_tests.rs#L38).
- **Gateway and release** observe [HTTP 202 and idempotency](../../talos-rs/crates/gateway/http/src/server/tests/messages.rs#L4),
  [HTTP 200 and one cancellation](../../talos-rs/crates/gateway/http/src/server/tests/active_turn.rs#L96), [EOF before admission](../../talos-rs/crates/gateway/app-server/src/runtime/request_scheduler_tests.rs#L186)
  and [the actual child process, persisted result and logs](../../talos-e2e/scenarios/06_tools/http_turn_cancellation.sh#L125).
- **Share execution P1** up to Worker acceptance and separately through Service
  input submission. Keep admission errors distinct from failures after admission.
  Preserve synchronization points, deadlines and the branch-specific cleanup.

### 3. Decode provider frames, stream a tool call and finish the answer

- **Providers** own native frames, split reads, bad JSON, call identifiers,
  phases, cache accounting and continuation. [OpenAI](../../talos-rs/crates/common/llm/openai/src/lib_tests.rs#L92),
  [Anthropic](../../talos-rs/crates/common/llm/anthropic/src/anthropic_tests.rs#L74) and
  [Bailian](../../talos-rs/crates/common/llm/bailian/src/bailian_tests.rs#L67) emit typed events.
- **Kernel** distinguishes [tool preface, inferred final and explicit final](../../talos-rs/crates/orchestration/agent-kernel/src/general_turn/tests/stream_tests.rs#L718),
  [Read results on either side of Done](../../talos-rs/crates/orchestration/agent-kernel/src/general_turn/tests/stream_live_tool_result_tests.rs#L120),
  [argument reconstruction and timeout](../../talos-rs/crates/orchestration/agent-kernel/src/general_turn/tests/stream_recovery_tests.rs#L69) and
  [two-round Bash accounting](../../talos-rs/crates/orchestration/agent-kernel/src/general_turn/tests/tool_loop_tests.rs#L60).
- **Tools and release** check [process-group termination and statuses 124 and 130](../../talos-rs/crates/action/tools/src/runtimes/bash_tests.rs#L503)
  and [HTTP SSE call IDs and output](../../talos-e2e/scenarios/06_tools/http_bash.sh#L52).
- **Share execution P2** for collecting and checking common typed events and
  for running the three Kernel completion cases separately. Retain provider
  payloads, event sequence, side effects, stdout, stderr and exit codes.

### 4. Recover Session history, follow live events and unsubscribe after restart

- **Store and Service** own [monotonic offsets](../../talos-rs/crates/orchestration/store/src/execution/tests.rs#L289),
  [idempotent projection](../../talos-rs/crates/orchestration/store/src/session/worker_projection_tests.rs#L108),
  [sparse replay to a fixed high-water mark](../../talos-rs/crates/orchestration/service/src/timeline/subscription_tests.rs#L128)
  and [retained product notices](../../talos-rs/crates/orchestration/service/src/history/service_tests.rs#L496).
  A notice can advance the public cursor independently of the Worker sequence.
  Preserve bounded history, partial Turns, tool companions, reset and rebuild.
- **Transport and clients** own [SSE IDs](../../talos-rs/crates/gateway/http/src/server/tests/events.rs#L83),
  [authenticated SDK delivery](../../talos-rs/crates/gateway/sdk/src/app_server_tests.rs#L773),
  [TUI recovery from the last event](../../talos-rs/apps/tui/src/tests/concurrency_tests.rs#L83),
  [Web deduplication](../../talos-app/web/src/features/chat/__tests__/running-turn.test.ts#L19)
  and [visible row and scroll stability](../../talos-e2e/scripts/running_turn.py#L231).
- **Share execution P4** in Desktop for subscribe, exit and reconnect. Keep
  [replay from event-7](../../talos-app/desktop/src/app-server-controller.test.ts#L53) separate from
  [unsubscribe with the original ID before any event](../../talos-app/desktop/src/app-server-controller.subscription-recovery.test.ts#L8).
  The latter must target the replacement subscription. Preserve renderer SDK
  tests, real process restart, DOM identity and rerender checks.

### 5. Compact a Session and settle maintenance usage

- **Worker and Kernel** own [the actual context window](../../talos-rs/crates/app/talos-worker/src/execution_history_budget_tests.rs#L70),
  source continuity and summary coverage. **Store** owns [settlement](../../talos-rs/crates/orchestration/store/src/session/agent_execution/settlement.rs#L14)
  through [Worker projection](../../talos-rs/crates/orchestration/store/src/session/worker_projection.rs#L334).
- **Service** exercises [both maintenance usage cases](../../talos-rs/crates/orchestration/service/src/service/compaction_tests.rs#L117) through
  `compact_session` with a test execution and SQLite. Each checks the returned,
  reloaded and stored Session plus Profile usage. [Embedded TUI](../../talos-e2e/scenarios/08_tui/embedded_session_controls.sh#L249)
  proves the command works.
- **Transfer C1** only the context-preservation result. Exercise zero and
  pre-existing usage in independent databases. Retain the direct Store contract,
  model validation, failed compaction, terminal events and the TUI path.

### 6. Define a Personal Agent, bind a Session and read it with identity opt-in

- **Worker and Store** own [parent binding and rejected child creation without writes](../../talos-rs/crates/app/talos-worker/src/harness_personal_session_tests.rs#L5)
  and [retired identities](../../talos-rs/crates/orchestration/store/src/session/personal_agent_compatibility_tests.rs#L7).
  **Service** checks [mixed ordinary and personal reads and lists](../../talos-rs/crates/orchestration/service/src/service/session_compatibility_tests.rs#L5)
  including omission of `agentId` from legacy JSON.
- **Gateway** separates [definition routing](../../talos-rs/crates/gateway/http/src/server/tests/product_routing.rs#L109)
  from Session reads. [Paired reads](../../talos-rs/crates/gateway/http/src/server/tests/handlers.rs#L260)
  compare actual HTTP with in-process App Server dispatch. This does not run a
  remote App Server or test child admission.
- **Clients and release** check [SDK calls](../../talos-rs/crates/gateway/sdk/src/app_server_tests.rs#L851),
  [URL escaping and both transports](../../talos-app/ts-sdk/packages/core/src/__tests__/agent-routing.test.ts#L8),
  [read-only versus send access](../../talos-app/web/src/pages/agents/AgentsPage.test.tsx#L66)
  and [definition lifecycle, documents, binding and stale revision](../../talos-rs/apps/app-server-test-client/src/personal_agents_e2e.rs#L10).
- **C2** covers omitted, false and true through the paired reads. They also
  check token totals and context usage. History sorting keeps its own extractor test.

## Journeys with independent coverage

The following twelve journeys receive **no credit for removal of a layer**.
The ledger counts shared implementations within layers only once. These
observations must survive any future consolidation.
A shared request is useful when it saves work inside a consumer. It cannot
establish two independent wire contracts, storage effects or UI transitions.

### Session and conversation state

| Journey | Domain, Worker and storage | Boundary, client and process | Why keep both |
| --- | --- | --- | --- |
| 7. Fork at a Turn, retry and delete the parent | [Store retry](../../talos-rs/crates/orchestration/store/src/execution/fork_tests.rs#L64) returns the same child without inheriting the parent index or receipt. [Retirement](../../talos-rs/crates/orchestration/service/src/service/destruction_retirement_tests.rs#L44) handles a different deletion tree. | [Web](../../talos-app/web/src/pages/chat/ForkTurnAction.test.tsx#L28) retains the request ID on failure and opens the selected Computer. [HTTP and persistence](../../talos-e2e/scripts/session_fork.py#L110) cover concurrent IDs, no extra charge, model, deletion and rebuild. | Sequential transaction retry, racing HTTP requests and a user retry after failure have different failure windows. |
| 8. Summarize, persist memory and reopen edited documents | [Kernel](../../talos-rs/crates/orchestration/agent-kernel/src/general_turn/tests/memory_summary_tests.rs#L4) keeps the cursor on failed writes. [Store](../../talos-rs/crates/orchestration/store/src/memory/memory_tests.rs#L244) handles missing, stale or corrupt indexes and repair. | [Gateway](../../talos-rs/crates/gateway/http/src/server/tests/handlers.rs#L409) reads memory and [cold Markdown](../../talos-rs/crates/gateway/http/src/server/tests/handlers.rs#L742). [SDK](../../talos-app/ts-sdk/packages/core/src/__tests__/client.memory.test.ts#L6) owns URL and abort. [Web](../../talos-app/web/src/features/memory/hooks/useMemoryPage.test.ts#L114) owns debounce and version selection. [App Server](../../talos-rs/apps/app-server-test-client/src/memory_e2e.rs#L60) updates user memory. [Release](../../talos-e2e/scenarios/07_memory/workspace_docs_api.sh#L312) observes external edits. | Document reload and summary durability can fail separately. Neither follows from correct token settlement in journey 5. |
| 9. Queue, edit, reorder, steer, interrupt and resume | [Queue](../../talos-rs/crates/orchestration/service/src/message_queue/service_tests.rs#L18) covers capacity two, revisions, invalid permutations and reservations. [Dispatch](../../talos-rs/crates/orchestration/service/src/turn/queue_dispatch_tests.rs#L332) owns lost acknowledgements and retries. [Interrupt](../../talos-rs/crates/orchestration/service/src/service/interrupt_queue_tests.rs#L4) pauses dispatch. | [HTTP](../../talos-rs/crates/gateway/http/src/server/tests/message_queue.rs#L30) owns typed full errors and transient SSE changes. [HTTP SDK](../../talos-app/ts-sdk/packages/core/src/__tests__/message-queue-client.test.ts#L6) and [RPC SDK](../../talos-app/ts-sdk/packages/core/src/__tests__/app-server.test.ts#L28) check six commands with different encodings. [App Server](../../talos-rs/apps/app-server-test-client/src/message_queue_e2e.rs#L16) checks the real limit of ten, streamed revisions, steering and interrupt. [Web](../../talos-app/web/src/features/chat/hooks/useSessionMessageQueue.test.tsx#L18) avoids retries on translation. [TUI](../../talos-rs/apps/tui/src/tests/message_queue_tests.rs#L46) keeps attachments and key behavior. | A TUI double cannot prove durable dispatch. Preserve HTTP bodies, RPC names and null values. Keep Service out of the client. |
| 10. Answer questions, approve or deny and reconnect | [Kernel](../../talos-rs/crates/orchestration/agent-provider-kernel/src/persisted_resume_tests.rs#L18) restores the original batch and attachments. [Service](../../talos-rs/crates/orchestration/service/src/turn/user_action_turn_tests.rs#L6) owns exactly-once resume, stale inputs and cancellation. [Recovery](../../talos-rs/crates/orchestration/service/src/turn/user_action_recovery_tests.rs#L6) checks no resubmission. | [HTTP](../../talos-rs/crates/gateway/http/src/server/tests/messages.rs#L215) submits a dynamic tool result. [TS HTTP](../../talos-app/ts-sdk/packages/core/src/__tests__/turn-input.test.ts#L6) and [RPC](../../talos-app/ts-sdk/packages/core/src/__tests__/app-server.test.ts#L142) send different actions. [Web](../../talos-app/web/src/features/chat/__tests__/streaming.user-action.test.ts#L27) and [TUI](../../talos-rs/apps/tui/src/user_action_tests.rs#L22) own choices and interaction state. [HTTP release](../../talos-e2e/scenarios/13_interaction/user_action_http.sh#L227) and [terminal release](../../talos-e2e/scenarios/13_interaction/user_action_tui.sh#L209) verify action identity, reconnect and actual side effects. | A dynamic result, selected option, free text and allow-once decision exercise different variants. Preserve denial and cancellation markers. |
| 11. Spawn a child, send a follow-up, wait and interrupt | [Tools](../../talos-rs/crates/action/tools/src/tools/subagent_tests.rs#L164) supply trusted parent identity. [Authorization](../../talos-rs/crates/orchestration/service/src/subagent/authorization_tests.rs#L174) rejects stale callers. [Follow-up](../../talos-rs/crates/orchestration/service/src/subagent/follow_up_tests.rs#L4) reuses the binding. [Wait](../../talos-rs/crates/orchestration/service/src/subagent/wait_tests.rs#L35) handles long histories and concurrent waiters. [Interrupt](../../talos-rs/crates/orchestration/service/src/subagent/interrupt_tests.rs#L33) clears durable continuation. | [Web](../../talos-app/web/src/widgets/message-list/ToolResultRenderer.test.tsx#L119) renders server results and failures. [Release](../../talos-e2e/scenarios/06_tools/agent.sh#L35) correlates accepted input with the same child Turn, call IDs and the final changed answer. | The release success path cannot establish authorization, pending waits, terminal retries or personal scope inheritance. |
| 12. Schedule a Goal or Loop, steer and restart | [Store](../../talos-rs/crates/orchestration/store/src/automation/goal_loop_tests.rs#L101) owns binding and usage. Service owns [initial delay](../../talos-rs/crates/orchestration/service/src/automation/goal_loop/initial_delay_tests.rs#L20), [concurrent claims](../../talos-rs/crates/orchestration/service/src/automation/goal_loop/cross_runtime_tests.rs#L21) and [lifetime settlement](../../talos-rs/crates/orchestration/service/src/automation/goal_loop/lifetime_tests.rs#L171). | [HTTP](../../talos-rs/crates/gateway/http/src/server/tests/automation.rs#L25) checks the public request boundary. [App Server and embedded](../../talos-rs/apps/app-server-test-client/src/main.rs#L50) already use `automation_e2e::run`. Retain [distinct durable input IDs](../../talos-rs/apps/app-server-test-client/src/automation_e2e_support.rs#L165), [process restart](../../talos-rs/apps/app-server-test-client/src/automation_restart_e2e.rs#L101), [Web status](../../talos-e2e/scripts/automation_web.py#L179) and [terminal Turn order and timing](../../talos-e2e/scripts/automation_tui.py#L24). | The common runner has already been counted. A new process, parallel runtimes and an updated badge establish different facts. |

### Identity, resources and deployment

| Journey | Domain, Worker and storage | Boundary, client and process | Why keep both |
| --- | --- | --- | --- |
| 13. Sign in, restore a cached account and lose authentication | [Auth](../../talos-rs/crates/infra/auth/src/cloud_login_tests.rs#L175) owns grant races, cancellation, late completion and failed cache commits. [App Server](../../talos-rs/crates/gateway/app-server/src/auth_tests.rs#L60) owns local session access and purge. | [Desktop](../../talos-app/desktop/src/app-server-controller.auth-recovery.test.ts#L39) fences stale accounts and cursors. [Web](../../talos-app/web/src/features/auth/hooks/useAuthBootstrap.test.tsx#L51) distinguishes signed-out state from an outage. [Device login](../../talos-e2e/scripts/computer_workspace/authentication.py#L22) checks cache permissions, offline rejection and stable Worker credentials. | In-memory state, secure persistence and a subsequent process using the cache have independent failure modes. |
| 14. Register a Computer, revoke it, delete it and register again | [Control Plane](../../talos-rs/crates/orchestration/control-plane/src/agent_node_tests.rs#L12) enforces ownership. [Deletion](../../talos-rs/crates/orchestration/control-plane/src/deletion_tests.rs#L45) checks a single tombstone and expired credentials. [Desktop registration](../../talos-rs/crates/app/talos-base/src/desktop_registration_tests.rs#L519) keeps the UUID after revocation and replaces it after deletion while retaining files. | [HTTP](../../talos-rs/crates/gateway/http/src/server/tests/computers.rs#L31) checks 401, foreign 404, cache headers and redaction. [SDK](../../talos-app/ts-sdk/packages/core/src/__tests__/computer-routing.test.ts#L170) owns selection. [Web](../../talos-app/web/src/pages/computers/ComputersPage.test.tsx#L57) owns owner-only actions and stale details. [Registration](../../talos-e2e/scripts/computer_workspace/registration.py#L202) and [deletion](../../talos-e2e/scripts/computer_workspace/deletion.py#L151) exercise restart, account switching and localized UI. | A missing item in a list cannot prove credential expiry, UUID replacement or retained local data. |
| 15. Upload, attach, preview and delete a file or its Project | [File service](../../talos-rs/crates/orchestration/service/src/file/file_tests.rs#L417) covers ownership and direct Store conflict. [Project deletion](../../talos-rs/crates/orchestration/service/src/service/project_lifecycle_tests.rs#L4) checks the earlier [Service guard](../../talos-rs/crates/orchestration/service/src/service/project_fs.rs#L100). [Preview](../../talos-rs/crates/orchestration/service/src/service/file_preview_tests.rs#L8) uses a personal File ID and separately a Session path. | [Gateway](../../talos-rs/crates/gateway/http/src/server/tests/files.rs#L15) and [SDK](../../talos-app/ts-sdk/packages/core/src/__tests__/client.files.test.ts#L15) check personal upload and scoped reads. [TUI](../../talos-rs/apps/tui/src/tests/pasted_image_tests.rs#L23), [Web composer](../../talos-app/web/src/features/chat/components/useComposerAttachments.test.tsx#L74) and [preview](../../talos-app/web/src/features/files/components/FilePreview.test.tsx#L37) own attachment identity and grant lifetime. [Local](../../talos-e2e/scenarios/12_files/local_model_input.sh#L125) and [S3](../../talos-e2e/scenarios/12_files/s3_lifecycle.sh#L77) exercise personal files. | These observations do not trace the same Project File ID through upload, preview and removal. Keep both deletion barriers and all scopes. |
| 16. Choose permissions, execute a tool and observe OS enforcement | [Policy](../../talos-rs/crates/action/tools-sandbox/src/permission_tests.rs#L57) maps modes and denied roots. [Facade](../../talos-rs/crates/action/tools-sandbox/src/facade_tests.rs#L184) runs evaluate → spawn with a provider and cached probe. [Tools](../../talos-rs/crates/action/tools/src/sandbox_e2e_tests.rs#L131) dispatch through the Worker path. | [TUI](../../talos-rs/apps/tui/src/permission_picker_tests.rs#L5) confirms full access twice. [Linux](../../talos-rs/crates/action/linux-sandbox/tests/provider_functional.rs#L87) exercises actual process restrictions. [Packaged runtime](../../talos-e2e/scenarios/14_sandbox/10_no_silent_fallback.sh) checks fallback behavior. | Keep real provider execution, platform controls and the user confirmation boundary. A policy object cannot prove process behavior. |
| 17. Select a Browser owner, control the desktop and disconnect | [Browser runtime](../../talos-rs/crates/action/browser/src/runtime_tests.rs#L117) owns private IPC, argument-bound capabilities and revocation. [SDK](../../talos-app/ts-sdk/packages/core/src/__tests__/browser.test.ts#L6) targets the selected Computer. | [Desktop host](../../talos-app/desktop/src/browser-host.cancellation.test.ts#L123) handles stalled cleanup. [Packaged scenarios](../../talos-e2e/scenarios/23_browser_container/README.md) verify actual frames and input release, Worker replacement, authenticated ownership and managed lifecycle. | Connection status cannot prove rendered pixels, released input or profile continuity. |
| 18. Upgrade an existing installation and reopen pending work | [Config](../../talos-rs/crates/infra/config/src/upgrade_tests.rs#L17) guards identity and malformed or insecure inputs. [Store](../../talos-rs/crates/orchestration/store/src/migration_tests.rs#L20) migrates older schemas. | [Upgrade history](../../talos-rs/crates/app/talos-upgrade/src/execution_history_tests.rs#L13) checks replay and rollback. [Workspace layout](../../talos-rs/crates/app/talos-upgrade/src/workspace_layout_tests.rs#L159) covers backup identity and a conflicting target. | A fresh database or successful parse cannot prove recovery of previous data, rollback or filesystem safety. |

## Coverage acceptance

For any future change, identify the starting state, actor, operation, failure
point, expected result and persistent or external effects in the old and
receiving cases. Exercise every original input and failure branch. Preserve
distinct timeouts, actual transport paths, auth boundaries, observable event
order, error details, side effects, recovery snapshots and diagnostics.
Keep the original case wherever the replacement would hide a failure.

Review [the source ranges and costs](execution-plan.md#source-ranges) before
counting savings. A shared case must still detect a defect in either consumer
even if both use the same generated types. Preserve runtime and dependency
boundaries when deciding where to place it.
