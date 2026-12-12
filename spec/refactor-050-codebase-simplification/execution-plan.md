# Refactor 050 · Execution plan and measurement

[Design and coverage ownership](design.md#workflow-reuse) · [Root plan](../../PLAN.md) · [PR #271](https://github.com/apilots/talos/pull/271)

## Decision and remaining work

Review [PR #271](https://github.com/apilots/talos/pull/271) on
`refactor/049-phase1-pb`. The [18 journeys](design.md#workflow-reuse)
support two assertion transfers and four groups of shared execution.
The implementation also replaces two simulated storage implementations,
eliminates the Agent/client cycle and shares Worker API signatures. Each
transport, authorization, recovery and UI observation keeps its own owner.

## Review after 051

Relative to the 050 checkpoint below, the architecture upgrade at `8f0fed530`
added 200 production and 262 test lines. The admission, recovery and warning
fixes add another 65 production and 137 test lines, including the SQLite
migration. Cumulative savings against `92e4895f3` are 15,785 production and
8,710 test lines (24,495 total). The two test targets remain open.

## Worker protocol cutover

Main `92e4895f3` adds child Session inspection, spawn model selection and browser
feedback. The manifest drives the child query through Gateway, App Server and
SDK consumers. HTTP keeps its query and path extraction. Six subagent control
operations use generated parameter and result codecs. Custom Gateway clients
implement the Personal Agent methods and `get_session_subagents`. Custom tool
definition providers also implement `ToolPromptProvider`.

The former 26 unary Environment RPCs now join the 26 Skill, Browser and Plugin
commands. The old service, individual request and response wrappers, empty
parameter DTOs and parallel method registry are removed. The progress stream
shares the new service and authentication header. Reserved numbers prevent
wire tag reuse. Run Server and Worker from the same build.

| Source | Main raw | Main SLOC | Branch raw | Branch SLOC | Net raw reduction | Net SLOC reduction |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Production including tracked SDK output | 277,435 | 258,287 | 261,385 | 242,745 | 16,050 | 15,542 |
| Tests, fixtures and E2E | 204,332 | 189,998 | 195,223 | 181,212 | 9,109 | 8,786 |
| Total | 481,767 | 448,285 | 456,608 | 423,957 | 25,159 | 24,328 |

Relative to `af68fbaf1` the integrated tree adds 36 production and 784 test
lines. Main added 1,012 and 748 respectively. This improves production savings
by 976 lines and costs 36 test lines after accounting for upstream changes.
The absolute test floor leaves **40,891** lines. The 30% floor requires 61,300
lines and leaves **52,191**. Neither target is met. Against the original frozen
`dfecef7a4` tree the branch saves 15,038 production and 8,361 test lines.

### Cutover validation

- Rust Nextest ran 2,515 tests across 72 binaries with 18 existing skips. The first run passed. After generating capabilities from live routes, 2,514 passed and the Kernel live-input streaming case hit its five-second limit. The unchanged case passed alone in 1.74 seconds.
- Frontend type checks, lint, repository checks and builds passed. Vitest passed 1,430 tests with one existing skip. All 17 repository tests passed. Local Python suites passed 273 tests with six skips.
- Formatting, both Clippy runs, product dependencies and release contract checks passed. Protocol regeneration produced no diff. Existing ts-rs warnings about unsupported Serde attributes remain.
- Checked both handshake directions against the previous descriptors. Mixed builds cannot complete the handshake. The replacement regression covers empty and unroutable capabilities.
- Real-service E2E remains reserved for release. CI monitoring is off.

## Implementation ledger

Historical test savings from `932995de9` to `af68fbaf1` include new helper and fixture costs.
These are disjoint groups, ordered by measured net reduction.

| Area | Test raw saved | Test SLOC saved | Surviving evidence |
| --- | ---: | ---: | --- |
| HTTP Gateway | 389 | 361 | SQLite-backed active Turns, queue, idempotency, cursor and SSE replay. C2 moves the three identity inputs into the paired HTTP and App Server case. |
| Worker and client | 340 | 355 | Direct and reverse RPC, admission, lease expiry, disconnect and durable cleanup. |
| Service, Store and Upgrade | 326 | 285 | Real SQLite for access and settlement, isolated Turn and child execution, paused reads and recovery. |
| Web, Desktop and browser SDK | 259 | 246 | Real QueryClient and Zustand instances, XHR, tracing, subscription recovery and unsubscribe. |
| Plugin, Skill and MCP | 241 | 246 | Application runtime and App Server client retain separate operations, credential and publication assertions. |
| Provider streams and Kernel | 108 | 91 | Native frames, call IDs, errors, phases and completion timing. |
| E2E scripts | 32 | 42 | Shared model response and SSE reads, independent credentials, first flush, diagnostics and terminal output. |
| Telegram | −1 | −1 | Shared message processing leaves the Session ID and webhook manager tests in place. |
| **Total** | **1,694** | **1,625** | **Production separately saves 877 raw lines and 853 SLOC.** |

The frozen file classifier now charges the former 190-line Turn recording
provider to tests under `test_support/`. It also charges 13 added lines in
`tracing.test-utils.ts` to production. These are classification effects.
Neither is extra work removed. All source combined fell by 2,571 raw lines
and 2,478 SLOC. Manifest, lockfile and documentation changes are excluded.
The only named Rust case absorbed was `session_identity_query_requires_explicit_opt_in`.
The routed read now checks the three inputs and the response from each entry point.

| Test metric | Required reduction from 203,584 | Already measured | Still needed |
| --- | ---: | ---: | ---: |
| Absolute floor | 50,000 | 9,145 | 40,855 |
| Percentage floor | 61,076 | 9,145 | 51,931 |

The original intervals are 50,000–70,000 and 30%–35%. Using integer raw
lines, the percentage interval runs from `ceil(203584 × 0.30) = 61076` to
`floor(203584 × 0.35) = 71254`. Meeting both requires a cumulative reduction
of **61,076–70,000**, leaving **133,584–142,508** test lines. Production
savings cannot close this gap. The prior 1,198-line batch is already included.

## Net reduction estimate

Historical estimate at `932995de9`, superseded by the ledger above. Current raw lines and SLOC
are measured from the exact intervals below. Replacement sizes are planning
estimates for formatted code, including retained portions of those intervals,
named cases, independent assertions, data, shared execution and diagnostics.
A change to an existing receiving test is charged at its incremental size.
Net raw savings equal the old intervals minus these costs. A range assumes
the proposed move passes the coverage checks. Actual savings can be zero.

| Journey and scope | Old raw | Old SLOC | Estimated replacement raw | Estimated net raw |
| --- | ---: | ---: | ---: | ---: |
| P3 · Plugin and MCP, two separate consumers | 586 | 580 | 409–462 | 124–177 |
| P1 · Turn admission and input delivery | 303 | 297 | 188–220 | 83–115 |
| P4 · Desktop subscription recovery | 149 | 127 | 67 | 82 |
| P2 · Provider events and Kernel completion | 450 | 415 | 336–386 | 64–114 |
| **Same-layer execution subtotal** | **1,488** | **1,419** | **1,000–1,135** | **353–488** |
| C1 · Service assertion through real SQLite settlement | 70 | 68 | 18 | 52 |
| C2 · Query inputs through the actual HTTP router | 11 | 11 | 1–4 | 7–10 |
| **Narrow checks absorbed by integrated cases** | **81** | **79** | **19–22** | **59–62** |
| **All six, conditional** | **1,569** | **1,498** | **1,019–1,157** | **412–550** |

C1 and C2 keep the Service and HTTP owners. Neither saves an entire layer.
At best, the two transfers cover 0.15% of the 42,549-line gap. Including the
four local execution changes brings the estimate to approximately 1.29% of that
gap. No other journey receives credit. The earlier similarity scan includes
overlapping regions, setup and other costs. Do not add it to this table.
See the implementation ledger for formatted net SLOC.

## Source ranges

All spans are inclusive at `932995de9`. Links open the first span in each file.
For each interval count `last − first + 1`. Take the union by file and line
before summing. These 17 files contain 1,569 distinct candidate lines. Only
the lines listed enter the estimate. Other evidence in the design explains
which observations remain.

Rust crate paths omit `talos-rs/crates/` in the link text.

| ID | Source | Lines | Raw | SLOC |
| --- | --- | --- | ---: | ---: |
| C1 | [`orchestration/service/src/session/service.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/crates/orchestration/service/src/session/service.rs#L520) | 520–545 | 26 | 26 |
| C1 | [`orchestration/service/src/session/service_tests.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/crates/orchestration/service/src/session/service_tests.rs#L669) | 669–712 | 44 | 42 |
| C2 | [`gateway/http/src/server/sessions_tests.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/crates/gateway/http/src/server/sessions_tests.rs#L3) | 3–13 | 11 | 11 |
| P1a | [`orchestration/agent/src/rpc_backpressure_tests.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/crates/orchestration/agent/src/rpc_backpressure_tests.rs#L61) | 61–156, 221–323 | 199 | 199 |
| P1b | [`orchestration/service/src/turn/running_input_tests.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/crates/orchestration/service/src/turn/running_input_tests.rs#L52) | 52–155 | 104 | 98 |
| P2a | [`common/llm/openai/src/lib_tests.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/crates/common/llm/openai/src/lib_tests.rs#L92) | 92–222 | 131 | 123 |
| P2a | [`common/llm/anthropic/src/anthropic_tests.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/crates/common/llm/anthropic/src/anthropic_tests.rs#L74) | 74–181 | 108 | 100 |
| P2a | [`common/llm/bailian/src/bailian_tests.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/crates/common/llm/bailian/src/bailian_tests.rs#L67) | 67–114, 338–367 | 78 | 73 |
| P2b | [`orchestration/agent-kernel/src/general_turn/tests/stream_tests.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/crates/orchestration/agent-kernel/src/general_turn/tests/stream_tests.rs#L689) | 689–821 | 133 | 119 |
| P3a | [`app/talos-base/src/mcp_oauth_tests.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/crates/app/talos-base/src/mcp_oauth_tests.rs#L172) | 172–245, 247–314, 331–393, 406–437, 482–501 | 257 | 256 |
| P3a | [`app/talos-base/src/mcp_credentials_tests.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/crates/app/talos-base/src/mcp_credentials_tests.rs#L252) | 252–296, 382–409 | 73 | 73 |
| P3a | [`app/talos-base/src/application_mcp_tests.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/crates/app/talos-base/src/application_mcp_tests.rs#L201) | 201–221, 262–295 | 55 | 55 |
| P3b | [`talos-rs/apps/app-server-test-client/src/mcp_e2e.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/apps/app-server-test-client/src/mcp_e2e.rs#L89) | 89–139, 159–211 | 104 | 100 |
| P3b | [`talos-rs/apps/app-server-test-client/src/plugin_lifecycle.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/apps/app-server-test-client/src/plugin_lifecycle.rs#L116) | 116–153, 208–233 | 64 | 64 |
| P3b | [`talos-rs/apps/app-server-test-client/src/skills_e2e.rs`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-rs/apps/app-server-test-client/src/skills_e2e.rs#L94) | 94–126 | 33 | 32 |
| P4 | [`talos-app/desktop/src/app-server-controller.subscription-recovery.test.ts`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-app/desktop/src/app-server-controller.subscription-recovery.test.ts#L1) | 1–105 | 105 | 87 |
| P4 | [`talos-app/desktop/src/app-server-controller.test.ts`](https://github.com/apilots/talos/blob/932995de974352d21eddc49ae9b73b2613e9de8f/talos-app/desktop/src/app-server-controller.test.ts#L53) | 53–96 | 44 | 40 |

## What a replacement must preserve

### C1 and C2 · Transfer individual observations

| Check | Existing evidence | Required receiver and cost | Stop condition |
| --- | --- | --- | --- |
| C1 | 26 lines of test-only forwarding and a 44-line recording-store case check that maintenance usage preserves context. The real [Store contract](../../talos-rs/crates/orchestration/store/src/session/agent_execution_tests.rs#L527) separately checks additive usage, context and unchanged counters. | Extend the [SQLite application case](../../talos-rs/crates/orchestration/service/src/service/compaction_tests.rs#L117) with two independent invocations. Allow 18 incremental lines for entry points, optional seed and expected values. `26 + 44 − 18 = 52`. | Keep the original if the zero-seed branch cannot be exercised through settlement or if model validation or any Store observation would disappear. |
| C2 | The 11-line extractor covers missing, false and true. The [existing paired handler case](../../talos-rs/crates/gateway/http/src/server/tests/handlers.rs#L260) covers missing and true. | Add the explicit `?includeAgentIdentity=false` route with expected `None`. A formatted input row costs 1–4 lines. `11 − (1–4) = 7–10`. | Keep the extractor if a default or invalid input can be masked downstream or if a separate parser assertion remains necessary. Count zero then. |

For C1 use the existing [in-memory SQLite path](../../talos-rs/crates/orchestration/service/src/service/service_tests.rs#L431).
Keep `ContextUsage(20, 100, 80, 1)` fixed and apply usage `(3, 2, 5)`.
A fresh Session must finish at `(3, 2, 5)`. A seeded Session must move from
`(10, 4, 14)` to `(13, 6, 19)`. Check return, reloaded Session and stored
record for each. Profile records only maintenance usage with no added Session
or Turn count. Retain [missing-model rejection](../../talos-rs/crates/orchestration/service/src/session/service_tests.rs#L440)
and failure recovery. Leave the public Store operation in place.

For C2 [shared_get](../../talos-rs/crates/gateway/http/src/server/tests/support.rs#L93) runs a real router and in-process
App Server dispatch on immutable state. Require HTTP 200 and payload equality.
Independently demand `None`, `None` and `Some("default")` in that order, 120
total tokens and 80 used context tokens. Preserve the mixed Session list,
omitted JSON field, URL encoding and identity authorization cases in journey 6.

### P1 through P4 · Share execution within each owner

The following cost splits are assumptions for sizing, in raw lines. A part
that needs new translation tables, shared mutable state across cases or a new
dependency edge should stay local. Recalculate from the formatted diff.

| Part | Reuse and retained observations | Replacement allowance | Net |
| --- | --- | ---: | ---: |
| P3a | Use [PluginManagerService](../../talos-rs/crates/app/talos-worker/src/manager/plugins/service.rs#L18), `McpDefinitionRef` and the installed registry for disable, enable, inspect and clear. Keep issuer failure, refresh lock, late callback, blocked refresh, bearer rotation and manifest changes. | 55–70 lines for shared operations and 190–207 case-specific lines | 108–140 |
| P3b | Use the same `AppServerClient` operations inside the three client journeys. Keep document roles and media types, digest, update while disabled, stable ID, removal, Playwright use and error output. | 45–55 lines for shared operations and 119–130 client-specific lines | 16–37 |
| P1a | Reuse `RunningHarness` for authorization, pinning, `NewTurn` reservation, guard, serve and acceptance. Each invocation owns the home, peer, lease, senders and channels. Keep the two [blocked](../../talos-rs/crates/orchestration/agent/src/rpc_backpressure_tests.rs#L168) and [disconnected](../../talos-rs/crates/orchestration/agent/src/rpc_backpressure_tests.rs#L231) branches outside the charged prefix. | 90–100 common lines and 20–30 invoking lines | 69–89 |
| P1b | Use Service start, hold, submit and replay with each original ID. Preserve normal replay, caller abort, delivery barrier, two-second start and one-second completion limits, and exactly one delivery. | 36–42 common lines and 42–48 case-specific lines | 14–26 |
| P4 | Reuse the existing [FakeBridge](../../talos-app/desktop/src/app-server-controller.test-support.ts#L4). Keep separate controllers and timers. Exercise restart after 10 ms both with a cursor and without an event. Verify the new destination `bridge-1-1` on unsubscribe. | 22 for execution, 13 for cleanup and imports, 15 for cursor assertions, 9 for unsubscribe and 8 for entries | 82 |
| P2a | Reuse the provider's [stream collectors](../../talos-rs/crates/common/llm/provider/src/test_support.rs#L113) and `ModelBlockStreamEvent`. Keep all nine cases with their own raw frames, native IDs, errors and expected events. | 30–40 shared lines and 216–238 provider-specific lines | 39–71 |
| P2b | Reuse [assert_streamed_text](../../talos-rs/crates/orchestration/agent-kernel/src/general_turn/tests/stream_tests.rs#L666) and the step execution across three cases. Preserve commentary, inferred final after round completion and explicit final timing. | 30–36 common lines and 60–72 case-specific lines | 25–43 |

## Next decision

The highest prior six-case estimate was 550 lines. The broader implementation
saves 1,694 test lines in total, including those six areas. Do not add the
forecast again. Keep independent coverage for journeys 7–18. Further reductions
require evidence of duplicated behavior with the same actor, state, failure
window and outcome. Do not extrapolate the remaining target from this batch.

## Original work packages

The 15 IDs remain independently reviewable and reversible on one branch and
one PR. Estimates from the original design are retained for comparison only.
They overlap and cannot be added to the measured totals. The original mapping
forecast was 8,500–9,500 lines with a roughly 350-line generator. The original
Phase 2 forecast was 9,000–14,000 lines. Both include implementation costs
when evaluated.

| ID | Ordering and scope | Acceptance evidence | Original expected reduction |
| --- | --- | --- | ---: |
| T1.1 | Start with `agent-pb` descriptors, accessors and capabilities | Same-build bindings, descriptor validation and partial-capability dispatch | 100–350 added |
| T1.2 | After T1.1 derive enums and compatible shapes in `agent-protocol` | Zero values, optional presence, unknown values and oneof round trips | 2,800–3,800 |
| T1.3 | After T1.2 retire mechanical Environment, Plugin and Harness mappings | Preserve semantic validation, typed errors and domain-only projections | 5,500–6,800 |
| T1.4 | After T1.3 share gRPC and Connect signatures in Agent and client | Registration, Start and CompactSession sharing Run, SubmitInput, auth, deadlines and cancel | Measure both paths |
| T1.5 | After T1.4 and T2.1 reuse public messages and secondary envelopes | Worker cutover in [design](design.md#architecture-and-reuse), JSON, Schema and TS parity, no private state leakage | Measure cutover |
| T2.1 | Define product method metadata in App Protocol | Decode, schema and binding consistency for generated methods | 1,400–2,000 |
| T2.2 | After T2.1 expand Gateway, App Server and SDK forwarding per consumer | Local, remote, embedded and control-plane exceptions stay with their owners | 3,000–4,000 |
| T2.3 | After T2.1 generate TS SDK methods | Regenerate tracked output and type-check actual clients | 1,200–1,800 |
| T2.4 | After T2.2 share standard HTTP JSON adaptation | Preserve actor, status, error body, streaming, OAuth, preview and binary behavior | 1,500–2,200 |
| T3.1 | Store and SQLite | Real migrations, row and JSON decoding, pagination, crash recovery and transaction isolation | 2,000–3,500 |
| T3.2 | Config and provider transport within their existing crates | Upgrade behavior, overrides, retry ownership and native stream parsing | 2,300–4,000 |
| T3.3 | Tools | Typed arguments, workspace policy, output budget and error reporting | 2,000–3,500 |
| T3.4 | TUI picker and rendering | Keyboard, focus, scrolling, terminal rendering and build isolation | Measure actual |
| T3.5 | After T2.3 remove repeated Web wrappers, forms and styles | Feature boundaries, rerender, node identity, errors and accessibility | 5,000–8,000 |
| T4.1 | Across all phases, business coverage and E2E | Every input, branch, effect and recovery observation survives, with all shared costs included | 50,000–70,000 and 30%–35% of test lines |

## Workflow acceptance

[Coverage decisions](design.md#workflow-reuse) · [Root plan](../../PLAN.md)

### Counting rules

Use committed trees for both sides. Preserve the initial main at `dfecef7a4`,
the previous checkpoint at `917a5932c` and the inspected source at `932995de9`.
Record the new revision separately for any subsequent implementation.
Compare each batch with its immediate predecessor and cumulative progress
with its integrated main. Show the original baseline separately after each sync.

1. Count tracked `rs ts tsx js jsx mjs cjs py sh sql css scss html proto`
   source. Count one raw line per newline plus a final unterminated line.
   Exclude documentation, lockfiles, configuration and untracked output.
2. Assign whole files to tests under `talos-e2e/`, `talos-bench/`,
   `talos-rs/apps/app-server-test-client/` and `talos-rs/apps/tui/src/test_support/`.
   Include path components `tests`, `test`, `__tests__`, `fixtures`, `mocks`,
   `test_support` and `test-utils`. Include filenames containing `_test`,
   `.test.` or `.spec.`, named `test_support.rs` or `test_fixtures.rs`,
   or ending in `-tests.sh`, `.fixture.ts` or `.fixture.tsx`.
3. In other Rust files include complete syntax-tree items gated by
   `cfg(test)` or `cfg(all(test, ...))`, including attached attributes.
   Count remaining source as production. Use language-aware Pygments tokens
   for SLOC, excluding blank lines and comments. The same line can enter
   only one category.
4. Charge every new helper, generated checked-in file, macro, table and
   test-support module once. Disclose substitutions into excluded data or
   production code separately and deduct those costs from claimed test savings.
   Moving files, disabling formatting and deleting comments earn no credit.
   Keep actual production and test totals separate from estimates.

### Validation

- During implementation run the related cases only. Use `just test -p <package>`
  with a Nextest filter for affected Rust cases and the corresponding targeted
  frontend or local scenario cases. Preserve Git hooks, lint, timeouts, skips
  and assertion strength. Preserve per-case state and diagnostic names.
- At final local acceptance run `just fmt-check`, `just clippy --locked --all-targets`,
  `just clippy-tests`, `just deps-check`, descriptor checks, same-build Server
  and Worker interoperability and `just gen-app-protocol`. Verify repeatable output.
  Run `just test --workspace --features talos-base/server`,
  `pnpm --dir talos-app check:repo`, `pnpm --dir talos-app ci:frontend-app`
  and the local Python suites. Record initial failures and isolated reruns.
- Compare case and observation inventories with the starting revision. Require
  no coverage loss and no new skips. Run real-service `just e2e` only at
  release. CI monitoring remains disabled.

### Recorded results

The previous workflow batch is included in the cumulative table.

### Net reductions from `917a5932c`

| Workflow | Production raw | Production SLOC | Test raw | Test SLOC | Total raw |
| --- | ---: | ---: | ---: | ---: | ---: |
| Worker execution | 202 | 210 | 265 | 279 | 467 |
| Session recovery | 453 | 445 | 514 | 525 | 967 |
| Gateway contracts | 954 | 840 | 419 | 386 | 1,373 |
| Net reduction | 1,609 | 1,495 | 1,198 | 1,190 | 2,807 |

Count each source file once. Worker includes the agent, agent-client and
talos-worker crates. Gateway includes HTTP, Gateway Core, SDK and TUI client
changes. Session includes the recording store used by HTTP tests, Prompt,
Kernel, the Kernel provider, Service and Store. Shared fixtures, macros and
test-only modules count toward the totals. All 325 named Rust tests in the
affected files retain their names in the same files.

### Cumulative change from `dfecef7a4`

Historical checkpoint at `af68fbaf1` before the next main sync.

| Source | Main raw | Main SLOC | Current raw | Current SLOC | Net raw reduction | Net SLOC reduction |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Production including tracked SDK output | 276,423 | 257,368 | 261,349 | 242,756 | 15,074 (5.45%) | 14,612 |
| Tests, fixtures and E2E | 203,584 | 189,292 | 194,439 | 180,470 | 9,145 (4.49%) | 8,822 |
| Total | 480,007 | 446,660 | 455,788 | 423,226 | 24,219 (5.05%) | 23,434 |

The production comparison includes 997 additional raw lines of checked-in
SDK output (848 SLOC). Both revisions use the counting rules above.

### Local acceptance after the layer changes

- Rust workspace with `talos-base/server` and six test threads passed 2,511 tests across 72 binaries. The 18 existing skips remain. The three identity opt-in assertions now run through HTTP and App Server. No new skip was added.
- The first SQLite conversion failed four HTTP cases because synthetic replay facts advanced the cursor of an empty Worker. Isolating replay from live execution fixed all nine targeted timeline, queue and active Turn cases. Channel now declares Tokio's multithread runtime directly. The seven standalone Telegram tests passed. The Connect fixture keeps its temporary journal through server drain.
- Frontend type checks, lint, repository checks, builds and 1,416 tests passed with one existing skip. Local Python suites passed 272 tests with six Linux-only skips on macOS. DeepSWE required its pinned Pier 0.3.1 in a separate environment.
- Formatting, both Clippy checks, product dependencies and release policy passed. Protocol regeneration left tracked artifacts unchanged. Existing ts-rs warnings about unsupported Serde attributes remain.
- Real-service E2E is reserved for release. CI monitoring remains off.

### Historical validation at `932995de9`

- Focused checks passed for all three workflows. The final Worker fixture
  extraction and SDK macro scope change passed their full package runs
  (87 Agent and 24 SDK tests).
- The two full runs of `just test --workspace --features talos-base/server`
  selected the same 2,512 tests across 72 binaries as the previous checkpoint,
  with 18 skips. The first passed 2,511. The HTTP connection test returned
  `ProviderUnavailable` with the system proxy enabled. It passed with `NO_PROXY` and
  `no_proxy` set to `127.0.0.1,localhost,::1` for the test process only.
  The second run passed 2,510, including the HTTP case. Kernel live input
  exceeded its five-second deadline and MCP OAuth found a pre-existing
  plugin in a reused process-specific temporary directory. MCP OAuth passed
  on a serial rerun. Kernel live input timed out again in that run and
  passed alone in 2.39 seconds. Assertions and deadlines were unchanged.
- `pnpm --dir talos-app ci:frontend-app` passed type checking, lint, repository
  checks, builds and 1,416 tests, with one existing skip.
- Local Python suites passed 261 tests across policy scripts, the runner,
  browser fixtures and Bench. Bench initially lacked Harbor. The rerun used
  the repository's pinned Harbor 0.25.0 in an isolated environment. Six Linux
  process tests were skipped on macOS.
- `just gen-app-protocol` left tracked artifacts unchanged. Existing ts-rs
  warnings about unsupported Serde attributes remain. Formatting, error
  contract, product dependencies and release policy checks passed.
  `just clippy --locked --all-targets` passed after moving the shared SDK
  macro to the SDK crate root.
- Real-service E2E remains a release check. CI monitoring stays disabled.

## PR #271 review issue tracker

The dispositions below record the last implementation review. They carry
forward unfinished production tasks and do not grant any additional savings.

The current comparison point is integrated main `92e4895f3`. The original targets still apply.
The maintainer opened review while the reduction work remains paused.

| ID | Review issue | Disposition | Status |
| --- | --- | --- | --- |
| R01 | Spec and baseline | Link both refactor-050 documents and use the same integrated main revision for production and tests. | Corrected |
| R02 | Phase 1B | All 52 unary Worker environment operations use one ingress. Worktree progress remains a stream on the same service. Automation retains its Worker-to-Server authority. | Environment cutover complete |
| R03 | Mirror DTOs | Reuse nine more prost messages directly, including Agent Definition read/update/delete, both metrics, question, search match and two configuration results. Keep provider kinds and validated identities typed. | Partial |
| R04 | Generator and registry size | The agent-protocol generator fell from 3,557 to 2,786 lines. All 84 translated enums come from descriptors. Only the 42 domain path exceptions require explicit bindings. The struct registry fell from 199 to 190 entries. | Size target open |
| R05 | RPC mappings | Descriptors generate 52 environment signatures and resolve 19 transport methods across Harness and TalosServerService. The capability set comes directly from the routed operations. Control modes, deadlines, capability checks and reload reservations remain explicit. | Implemented |
| R06 | Handwritten codecs | Generated codecs now cover subagent control, configuration, directory and preview DTOs. Retain OAuth, validated paths and domain-specific checks. | Semantic adapters retained |
| R07 | Public PB coupling | Only public messages with matching semantics are shared. The message crate lives in `crates/common/agent-pb` and keeps gRPC optional. Schema descriptions live with the proto declarations. Public JSON, Schema and TS metadata remain explicit. | Boundary retained |
| R08 | Gateway policy | Gateway, App Server, SDK and Embedded SDK own their dispatch overrides. The Gateway trait, SDK methods, Personal Agent routes and HTTP scope bindings use the shared manifest. | Implemented |
| R09 | Boxing and public exposure | prost-build loads a single descriptor set for helpers and prost/tonic. Build inputs come from the two existing proto directories. Boxing and public exposure remain explicit layout and API choices. | Partial |
| R10 | Production reduction | Count the generator, policy tables, shared helpers and checked-in SDK output. Keep required fields, managed upgrades and Personal Agent defaults. | Target open |
| R11 | Test reduction | Retain the 50,000–70,000 raw-line target with all coverage. Include test support, shared fixtures and Rust cfg(test) blocks. | Target open |
| R12 | Delivery units | The maintainer requested a single branch and the existing PR. | Accepted deviation |
| R13 | Pre-existing upward dependencies | Prompt depends on Common contracts in production. Channel orchestration lives in Server composition, the SDK in Gateway and Agent RPC interoperability tests in the client. | Production edges and test cycle removed |
| R14 | Crate count | Both revisions have 62 workspace members. The dependency gate checks product composition. | Corrected |

### Previous checkpoint at `917a5932c`

| Source | Main raw | Main SLOC | Current raw | Current SLOC | Net raw reduction | Net SLOC reduction |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Production including tracked SDK output | 276,423 | 257,368 | 263,835 | 245,104 | 12,588 (4.55%) | 12,264 |
| Tests, fixtures and E2E | 203,584 | 189,292 | 197,331 | 183,285 | 6,253 (3.07%) | 6,007 |
| Total | 480,007 | 446,660 | 461,166 | 428,389 | 18,841 (3.93%) | 18,271 |

The test shortfall was **43,747 raw lines** against the lower bound of 50,000.
The production total includes 997 additional raw lines of checked-in SDK output
(848 SLOC). Untracked build output, configuration, lockfiles and documents are
excluded. That batch removed 776 production lines (738 SLOC) and 735 test lines
(707 SLOC), after charging shared implementation costs.

A scan of eight consecutive code lines found 3,131 repeated test lines after
whitespace normalization and 6,093 after also normalizing literals. It counts
later occurrences of matching windows with at least 90 characters, merging
overlaps. The counts include distinct assertions and omit non-local similarities.
The scan cannot establish a safe deletion budget.

That batch consolidated Service and Store setup, Kernel providers, search
requests and local CLI/HTTP fixtures. Database lifetimes, migration boundaries,
Worker recovery, cancellation, tool invocation identity and failure logs remain
case-specific. Gateway, Web and TUI already share their core fixtures. Remaining
similarities cross authentication, streaming, focus and DOM identity boundaries.

The transport and Connect macro outputs, required capabilities, control modes
and timeouts matched the previous expansion byte for byte. The 988 accessors
and 665 codec functions retained their bodies after descriptor discovery replaced
manual registration. The comparison allows declaration order to change.

### Verification at `917a5932c`

- The 206 named Rust tests in the affected test files retained their names.
  The focused runs passed 408 protocol, Kernel, Service, Store and local transport
  cases and 53 protocol and search cases. These runs overlap.
- The local Python suites passed all 10 browser fixtures and 54 runner tests.
  The disposable checkout now includes the networking helper used by lifecycle
  cleanup. The CLI comparison preserved successful and failed output and exit codes.
- `just gen-app-protocol` regenerated the same JSON Schema and TypeScript files.
  `pnpm --dir talos-app check:repo` and formatting checks passed.
- `just test --workspace --features talos-base/server` ran 2,512 tests across
  72 binaries. The first run passed 2,509 and skipped 18 ignored tests.
  The three timeouts in progress cancellation, live input and account maintenance
  all passed on a serial rerun with unchanged assertions and deadlines.
  The Store history and Kernel event projection cases passed after lint cleanup.
- `just clippy --locked --all-targets` passed.
- Real-service E2E stays with release validation. CI monitoring remains disabled.
