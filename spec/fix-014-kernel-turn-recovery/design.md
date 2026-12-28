# Kernel Turn context across user actions

FIX-014 · Active design · Clean implementation from main · Inspected baseline `27ff983d4`

## Product contract

A Turn begins with a task. The user can refine it while the model works,
answer a question, submit a form, approve a command or supply a dynamic
tool result. The same task continues after each answer, even if the host
restarted while waiting. A new user instruction changes the task. An
approval only resolves the specified action.

For example, start a report, add “Keep the report private”, read a source,
and approve one command. On the next request the model must see the task,
the refinement in its actual position, the previous read and the approved
result exactly once. The original command must have run once. The answer
must not create a new goal, grant broader permission or reactivate those
Skills in an unrelated Turn.

**Equivalence rule.** Given the same admitted inputs at the same boundaries,
tool outcomes, model and effective policy, the first model request after
a wait must have the same ordered semantic content as the uninterrupted
loop at that point. Apply normal compaction, expiry and budget rules in
both paths. Preserve the effect of legitimate policy changes and fail
closed on invalid identity or missing mandatory context. A Turn ID, a
correct UI history and a plausible final answer alone cannot prove this.

This applies to all Kernel hosts, streamed and collected execution, Project
and non-Project Sessions. ACP providers retain their native continuations.
One new timeline fact exposes a live tool interaction. The existing Turn
states, input API, storage schema, Skill activation and model call budget
remain sufficient.

## Starting point and scope

Implement from a fresh worktree at the then-current `origin/main`.
**Discard the previous #372 code delta in its entirety.** Carry over only
the three local E2E changes listed in the plan and this revised design.
The prior branch is historical evidence. Do not merge it, cherry-pick its
implementation, refactor its snapshot, copy its unit tests or retain a
compatibility layer. Preserve all existing main tests. Use the current
main versions of Kernel, Provider, Harness and Store as dependencies.
Recheck the baseline if upstream has changed.

Users can answer a live tool request while previously admitted tools finish.
The same Turn continues across both live answers and durable waits.
No generalized persistence framework or separate “paused” lifecycle.

## Diagnosis and existing evidence

A logical Turn spans multiple invocations. Waiting releases an invocation
and its resources. The original implementation preserved just enough to
finish the pending tool batch. On resume, the adapter projected the action
response as an empty task, a new loop started with empty messages, and
only the unfinished exchange was rebuilt. A message already consumed by
the loop no longer belonged to the deferred queue. Its canonical event
could survive while its model context disappeared.

Static tracing found this split in the v0.1.7 approval path, the v0.1.8
Provider projection and the v0.1.16 deferred-input path. This does not
establish identical symptoms in every release. Before the first fix,
12 of 12 inspected request pairs lost the original User task after approval,
including all nine examples using a Skill. Earlier receipts survived more
reliably within one batch than across separate model rounds.

The earlier PR established that restoring model input repairs these examples.
Its separate pause representation could diverge whenever the loop gained
a field. Its message indexes also had to change on every trim. Neither
mechanism is part of this design.

## Interaction timing and bounded execution

The scheduler uses the configured `tool_parallelism` in every permission
mode. One slot preserves sequential execution. Parallel handlers must be
declared safe and read-only. Admission follows the assistant call order.
Only the head enters policy evaluation. Passing policy releases the next
admission before a parallel handler finishes. A question or form retains
that position until it has an answer. Serial tools can request permission
while reads run and enter the handler only after prior reads drain. The
same scheduler covers streamed calls and a resumed batch.

When other tools are active, the Provider records `userActionRequested`
with the existing typed action on the running tool block. The Turn remains
running. Web, Desktop and TUI show one action. A reconnect projects it
from the journal until the matching User response arrives. Steer and
unrelated tool results leave it intact. Completed tool events stream as
they arrive. Model results follow assistant call order.

The existing Turn input endpoint checks Session ownership and uses the
Harness input reservation. The pipeline validates action ID and typed
response under the reservation, commits the User message, then delivers
the answer once to the requesting call. Dispatch reuses the registration
guard, sandbox fingerprint and original arguments. A grant belongs to one
call. The next tool must obtain its own decision. Live delivery handles
sandbox, question and form responses. External dynamic tools retain their
existing durable handoff. Use the same typed action response for external
results. A receipt is already complete. Validate its registered source and
project the result without invoking a replacement handler.

If readers finish first, the same reservation lock serializes handoff
against an answer. A reserved answer commits or rolls back first. Once
handoff wins, the action retains its ID and normal waiting settlement saves
the completed results and untouched calls. Clients preserve the open form.
Only this committed wait has a restartable continuation. A process crash
during active tool execution follows normal interrupted-run recovery.
Neither an in-flight task nor a live delivery channel is serialized.

### Decision semantics and acceptance

| Input | Effect on the current Turn |
| --- | --- |
| Steer | Commit in submission order. Deliver after the current exchange, before the next model call, including finalization. |
| Allow once | Recheck the exact call and grant. Respect capacity and read/write isolation. |
| Deny | Return a rejection for that call and continue the batch. |
| Answer, submit, or dismiss a form | Return the typed result to the requesting tool. The model continues. |
| Sandbox Cancel or Stop Turn | Terminate this Turn. Stop in-flight work, discard queued calls, close open blocks, and never start another model request. |

An approval Cancel must first match the current action and be committed exactly
once. Harness owns cancellation through the existing Run control and settlement.
A waiting cancellation releases the continuation without re-entering the model.
Verify both live cancellation with a blocked reader and cancellation after a
durable wait. Assert one cancelled settlement, no queued side effects and no
additional inference. Form dismissal retains its existing tool-result contract.
Clients clear the matching interaction when the Turn ends, even if another
client stopped it and no separate action response was submitted.

The same reservation serializes durable admission, delivery and draining at
model, wait and terminal boundaries. Reserve capacity before committing.
Drain the existing Provider inbox directly, then release the reservation lock
before resolving files. At a durable wait retain raw inputs only. At a terminal
boundary close admission atomically when no further model work is needed.
Settle every completed batch and its usage before applying the loop guard.
Close each compaction block at its terminal stage, before any message handoff.

## Decision and boundaries

Use the durable fields of [GeneralTurnLoopState](../../talos-rs/crates/agent/kernel/src/general_turn/types.rs)
as **TurnContext**. This is the Kernel's running data from admission through
completion. The loop owns it by value. Move it into the existing private
Provider continuation on wait and back into the same loop on resume.
Serialize that value directly. No field-by-field suspension or restoration,
parallel applied-message list or second state machine.

| Existing owner | Responsibility |
| --- | --- |
| [Harness](../../talos-rs/crates/agent/harness/src/invocation/recording.rs) and [execution Store](../../talos-rs/crates/orchestration/store/src/execution/read.rs) | Authoritative Session binding, active Turn, generation, waiting sequence, action type and response validation, admission, events, cancellation, recovery and cleanup. |
| [Provider](../../talos-rs/crates/agent/provider-kernel/src/continuation.rs) | Existing versioned envelope, event mapper handles and execution-scope checks. Encode one context, supply the typed response and resolve current capabilities. |
| Kernel TurnContext | Original task, ordered working messages and loop data used on the next step. One owner during execution and across waits. |
| [PreparedGeneralTurn](../../talos-rs/crates/agent/kernel/src/general_turn/prepare.rs) and the remaining loop fields | Per-invocation prompt projection, resolved resources, channels, cancellation, execution handles, clocks, current output and diagnostics. Drop them on wait. |
| [AgentRunCheckpoint](../../talos-rs/crates/common/agent-protocol/src/checkpoint.rs), Session history and summaries | Existing reducer, UI and completed-history projections. They cannot recover normalized model calls, trimmed exchanges or per-Turn guard state. Never replay the journal into the model or add a second transcript writer. |

### Data owned once

| Data | Representation and reuse |
| --- | --- |
| Task | Existing `UserInput` (text and ordered File IDs) and `SkillSelector` values. The first User message is built by the prompt path alone. Keep it out of the incremental message list. |
| Prompt continuity | Carry the effective `PromptLoadPolicy` and a stable digest of the ordered active Skill sections and registration/automation instructions. Use the actual final assembly and applied cursor. Keep these values directly on the context. Exclude the rendered system prompt. |
| Working messages | One ordered sequence of additional user inputs and existing assistant/tool `ChatMessage` values, including the open exchange. Reuse normalized calls, protocol reasoning continuation, bounded tool output and tool image IDs. |
| Waiting only | Narrow the existing `PendingUserActionRequest` to action identity, original execution call, sandbox fingerprint, ordered unexecuted calls and deferred raw inputs. Executor arguments can differ from normalized model arguments. Keep display parameters on the Harness action. |
| Loop progress | Reuse the existing guard, retained memory entries with expiry, and completed `ToolResultLog` evidence needed by continuity even after trimming. Derive tool success only from completed results. Preserve bounded path and grep evidence with each outcome, without a second call ledger. |
| Accounting | Move existing loop fields for rounds, usage, last model usage, tool call count and elapsed active time into TurnContext. Count results and errors from completed outcome records. Derive `TurnExecutionMetrics` at emission via the current metrics builder. No second stored totals or restore mapping. |

One existing `KernelProviderContinuation` contains version and scope,
mapper handles, one TurnContext and one required
pending request. The last two are **siblings** on the waiting outcome.
TurnContext has no pending slot, status or copy of
the envelope. The pending request carries no context or copy of the exchange.
Use the existing waiting and terminal variants. Move display parameters
into the public waiting action before encoding. The typed answer and input reader exist only for the invocation.
The pending request owns action and call IDs. Keep the completed-history
cursor in one place in the scope metadata. Remove the old envelope metrics
field. Fold elapsed active time into the
context once per wait, reset the invocation's monotonic clock on re-entry
and never charge human wait time. Avoid recharging maintenance usage.

Reuse [KernelAgentEventMapper::resumed](../../talos-rs/crates/agent/provider-kernel/src/event_mapper.rs)
with the existing waiting message and block IDs. Its call to
`resume_open_tool_calls` rebuilds all open handles from the event sink and
checks the waiting block. Do not persist an extra map. Use the same invocation-scoped input reader for live and deferred messages.
On a second wait move raw inputs to the next pending request before appending
newly admitted messages. Prepare them only when the batch closes.

### One ordered sequence

Use a Kernel-local entry with two alternatives only where the sources
differ. An assistant or tool entry owns its existing `ChatMessage`. A
live user entry owns its existing `UserInput`, the digest of its rendered
instructions and an invocation-only prepared view. The view supplies the
message, attachment cost and authorized upload handles via the existing
[active input path](../../talos-rs/crates/agent/provider-kernel/src/execution.rs).
Skip prepared bytes and handles during serialization. Build
`ActiveTurnInput` when first consumed at a model boundary. On resume re-prepare the same
entry in place and validate its digest before dispatch. No new shared
LLM message fields, custom wire transcript, synthetic digest message or
lookup by numeric position. The prepared view is a cache attached to its entry. It has no independent
identity and no durable representation. Keep the initial task on the existing prompt
path because it also drives tool selection and registration.

Adapt [grouping and trimming](../../talos-rs/crates/agent/kernel/src/general_turn/working_context.rs)
and [image preparation](../../talos-rs/crates/agent/kernel/src/general_turn/attachments.rs)
to borrow the current message view per entry. Limit images on the owning
tool entries. Materialize a flat message vector only where the model
request already needs one. Use the same projection for normal steps and
forced finalization, preserving their distinct request-only instructions.
Reconstruct skipped provenance by entry type. Never append progress nudges,
system sections or resolved attachments to the durable sequence.

Keep the latest applied instruction, trailing user inputs and unfinished
exchange under the existing budget rules. Trim complete groups once.
Trimming a live entry releases its model attachment charge. Remove a
text-only entry. For uploads keep the entire ordered file-binding group
in its original user entry, drop the text and omit that entry from the
model view and future trim candidates. Preserve duplicates across groups.
For groups [F1,F2] and [F3,F1], trimming the first still leaves both groups
intact for reauthorization. Only the browser upload view may collapse
duplicates, keeping the first occurrence. Resolve each group via the existing [scoped reader](../../talos-rs/crates/app/talos-files/src/reader.rs).
Do not concatenate groups, bypass file limits or run trimmed uploads
through model-inline validation. The same file can occur in two admissions.
Never retain discarded text or recreate trimmed messages.

The Provider uses `prepare_live_input` for visible live entries before entering
the loop. Populate each view in place. Derive active attachment cost and
browser handles from those views and authorized upload references, avoiding
a second mutable counter or position list. Reuse existing attachment
validation for initial input. Bind initial and applied inputs to their
authorized ordered file identities, metadata and content, using an existing
immutable content identifier where available or the [shared digest helper](../../talos-rs/crates/action/tools/src/state.rs)
on already resolved bytes. For initial and live input bind ordered,
length-framed text, rendered Skill name, canonical source path and body,
then file ID, display name, media type and content digest per file. Keep
only the file binding for trimmed uploads. Compare
on re-resolution, including uploads that outlive a trim. Never store raw
bytes in the checkpoint. Deferred files first resolve at delivery.

For tool `image_file_ids`, reuse the same file-binding rule and the
authorized `resolve_tool_images` path. Bind each image when produced or
first resolved, before releasing resolved bytes. Verify the identity and
content of retained images on re-resolution. A changed reference cannot
silently supply a different image. Remove its binding when the existing
image budget drops the image. Do not persist a second image list.

### What restart may change

- The [registry](../../talos-rs/crates/action/tools/src/registry.rs) consults
  process-local `DeferredToolState`. At wait capture the active deferred
  names using its existing `list` operation and bind each to the registered
  source, including the external server/tool identity where applicable.
  Bind the pending and queued calls in that same map, even when they did
  not require ToolSearch. Only previously activated names regain visibility.
  Keep base prompt hints independent of process-local activations. Only the
  per-request tool definitions reflect ToolSearch, so initial preparation and
  hot and cold resume use the same prompt budget.
  Store only these references in the context. On entry validate against
  the authorized registry without mutating Session state. Only after
  scope, inputs, instructions and budget checks succeed may the existing
  idempotent `activate` restore visibility for the bound Session, before
  dispatch and the next model tool list. Skip missing, disallowed or
  changed sources so unrelated work can continue. For outstanding calls
  targeting those sources use the existing denial path before dispatch.
  Never fall back to a same-name replacement, rerun ToolSearch or export
  Session activations to another Session.
- Apply current policy, file access, expiry and sandbox checks. Prompt
  reassembly can exceed budget if workspace instructions or model limits
  change. A resume that skipped compaction must fail the Turn with a typed
  budget error, without persisting a new `Blocked` compaction status.
  Before dispatch check the minimum cost of the base prompt, open exchange
  and latest retained Steer or the text of queued inputs. Exclude optional
  tool images. Leave trimming and deferred file resolution at
  the model boundary. A later Turn retains its normal compaction path.
- Use the existing [request projection](../../talos-rs/crates/agent/kernel/src/general_turn/step_request.rs)
  for expired tool memory and retained memory in ordinary and forced
  finalization paths. Keep each path's transient instructions separate.
  Other tool-local caches and external side effects remain under their
  owners. Equivalence assumes the same tool results and authorized catalog.

## One execution path

1. **Start.** Project a new message once. Initialize the task and policy
   through the existing request, registration and prompt builders. Apply
   history compaction once when needed. Bind the final effective selection,
   including text mentions, canonical paths and empty selections. Hash
   ordered sections with their kinds and lengths to preserve boundaries.
   Never replace a selected Skill with an identically named source.
2. **Advance.** [Apply the model step](../../talos-rs/crates/agent/kernel/src/general_turn/step_execute.rs)
   once and append completed results via the existing [tool batch](../../talos-rs/crates/agent/kernel/src/general_turn/tool_batch.rs).
   The assistant message owns text, normalized calls and protocol data.
   A pending call has no result yet. Use the batch collector's actual outputs.
   Within the open assistant exchange every call belongs to exactly one of
   completed, waiting or never started. Validate the partition. Keep never
   started calls in original order. Earlier reads can finish while a
   later call awaits a decision. That decision blocks new dispatches.
   IDs may recur in later rounds.
3. **Wait.** Keep the open assistant message and completed results in place.
   Ensure the unresolved calls agree with the pending execution work.
   Move input accepted behind that batch into existing `deferred_inputs`
   in admission order. Do not consume or expand it early. Finalize current
   invocation metrics and output once. Return the waiting action and
   context through the existing outcome before releasing runtime resources.
   Do not publish a successful tool result or final Session summary.
4. **Admit a response.** Harness resolves the exact committed wait and
   validates the response. A committed sandbox Cancel ends here through
   normal cancellation settlement. Otherwise the adapter decodes the private continuation
   before building the request. Reuse the original task for prompt, files,
   registration and tool selection. Refresh checkout, user scope, permission,
   sandbox and model capabilities. Rebuild the prompt at its pinned history
   boundary without repeating history maintenance. Verify active instructions
   and reauthorize retained inputs. Reject drift before executing tools.
5. **Continue.** Keep cumulative accounting through fallible work. Consume the
   response as control input in [the ordinary loop](../../talos-rs/crates/agent/kernel/src/general_turn/loop_run.rs).
   Resolve the pending call through the existing policy and executor, then
   dispatch only calls that never started. Append new results to the same
   sequence. A second wait repeats step 3, including newly admitted inputs.
   Once the batch closes, use the same `TurnInputs` reader to prepare and apply
   queued inputs once. Already applied entries never produce new admissions,
   output items or User events. Run the normal guard, trim and model path.
6. **Finish.** Build continuity once from the original goal and observed
   outcomes on trustworthy completion. Initial preparation owns prompt
   warnings and actual compaction. Apply the existing next-session policy
   once on the initial invocation, including its normal recovery reset.
   Avoid duplicating an update already staged by preparation. Resume uses
   the saved load policy only. It never replays warning or compaction
   writes, or derives a new Session state from a skipped compaction. Cancellation, failed
   recovery or interruption cannot fabricate progress or replace a valid
   prior summary. Release the context through normal settlement.

### Validation and persistence

Use [the existing waiting slot](../../talos-rs/crates/orchestration/store/src/execution/write.rs)
`turn_checkpoints.provider_continuation_json`. Main already stores versioned JSON inside the [opaque reference](../../talos-rs/crates/common/agent-api/src/continuation.rs).
Document this private contract and redact Debug before including input. Retire
the Kernel transcript request writer and Provider lookup and response copy
together. Keep existing Harness events and Session state updates. No user-supplied state or authority. Harness
and Store already validate the Session, user, workspace, bound Agent,
generation, active Turn, waiting sequence and action response. Do not
replicate the Session binding as a new owner. Keep the Provider's check
that its private action and Turn match admission, plus completed history
cursor, Project, tree, effective directory and selected model where they
can change independently. Reuse existing identity types. Refresh checkout
at suspension after an in-Turn worktree bind. Resolve again on entry and
reject any drift from that saved directory or tree before dispatch. A missing
or invalid continuation must fail explicitly.

Preflight the encoded outer reference including JSON escaping before
returning a wait. Keep the Store's independent check of
[MAX_EXECUTION_EVENT_BYTES](../../talos-rs/crates/common/agent-protocol/src/execution_events.rs)
(2 MiB less 1 KiB). Oversize yields a durable `sessionBudgetExceeded`
failure. No partial wait, truncation, spill file or raised ceiling.
No-wait Turns perform no continuation serialization or checkpoint write
for this feature. Repeated waits replace the one active value and still
incur cumulative write cost.

Keep [existing crash and settlement rules](../../docs/architecture/RUNTIME_ARCHITECTURE.md#settlement-state-and-recovery).
An unclaimed committed wait survives process replacement. A response may
resume only at an existing supported safe point. Once progress makes
replay unsafe, use existing failure and cleanup behavior. This feature
cannot guarantee exactly-once arbitrary external effects after a crash.
Version the incompatible private format once. Drain previous unclaimed
waits before rollout or rollback. Do not add a legacy reader.

## Alternatives and maintenance rule

- Holding the live loop across waits retains resources and loses progress on restart.
- Rebuilding from a Session summary, UI messages or the latest tool batch
  drops part of the model's input or changes its order.
- Serializing the whole invocation would capture ephemeral authority,
  channels and resolved data. Separately maintaining a pause DTO duplicates
  the loop's decisions about which fields matter.
- An incremental journal might reduce repeated writes but adds a second
  durable protocol and cleanup path. Reconsider only with measured need.

For any new field ask whether dropping it changes the next model request,
dispatch, budget, user-visible progress or final continuity. Give such
data one home in TurnContext or an existing authoritative subsystem.
Derive the rest on invocation entry. A new tool or Skill must not need
its own resume handler. Review all context mutations against this rule.

## Acceptance

Use the [existing host fixture](../../talos-rs/crates/app/talos-base/src/assembly/kernel_provider_persistence_tests.rs)
and [interaction HTTP scenario](../../talos-e2e/scenarios/13_interaction/user_action_http.sh).
Compare uninterrupted execution, same-process resume and a fresh host
over the same committed wait with fixed model, policy, history and inputs.
Observe the next actual model request, dispatch ledger, canonical events
and settlement independently. Normalize only known transport IDs, clocks
and incidental timing. Preserve semantic ordering and call IDs.

| Case | Required evidence |
| --- | --- |
| Report plus steer, Read and Bash approval | Inspect the original User task, already-applied steer and exact Read result before approval. After approval retain that order and add one matching Bash result. One command effect, same Turn and terminal history. |
| Live interaction and handoff | Hold a parallel read open. Submit a question followed by a form before releasing it. Repeat with drain before the form reply, verify the same action ID after restart and one receipt per tool. Approve a Bash command while a read is active and verify it writes exactly once after the reader finishes. Cancel a live Bash approval with a reader active and another tool queued. |
| Multiple approvals, questions, forms and dynamic results | Two calls in one batch and separate rounds retain all receipts. Original assistant text and protocol fields survive. Cover streamed and collected dispatch, denial and cancellation. |
| Files and Skills | Original and live File IDs resolve under current authority after restart. Deferred inputs appear only after the batch. Same-name Skills respect paths. Changed active sources fail before dispatch. No leakage to the next Turn. |
| Budget and continuity | Trimming, expired memory, tool images, retained upload IDs, forced finalization, repeated IDs, metrics and guard behavior match the uninterrupted path. Boundaries produce durable outcomes. |
| Lifecycle | Existing duplicate response, authorization, checkout, restart, clear, fork and interruption checks remain effective. No prior side effect is replayed. |
| Real Kernel | Repeat an ordinary edit with an answer constraint and two separate approved commands with a low-cost model. Verify receipts, published bytes and target in Project and non-Project examples without special publication logic. |

### Divide the proof between existing tests

The HTTP case selects a local Skill by path, verifies its body appears
exactly once, and restarts Server before approval. It compares the full
model message prefix and tool definitions across the wait, checks the
approved call and result, and verifies ordered terminal history and a
single command effect. ToolSearch must activate a deferred tool and
preserve its visibility across the restart. This mock scenario disables
optional MCP discovery because asynchronous browser installation can
change the catalog independently of the Turn. Live hosts continue to
use their current authorized catalog.
In a separate multi-wait fixture, admit additional input while calls are
pending and again during replay. Verify delivery order and uniqueness.
Use the host fixture for the three-way comparison of full
semantic messages including system and Skill sections, assistant text,
protocol data, model-facing arguments, files, tool definitions and order.
Keep the fixture inputs stable including effective permissions. Use a real
host process restart in the HTTP acceptance run to catch process-local
state such as deferred tools that a second Provider in one process retains.

Exercise a live approval (running A, waiting B, queued C), a ToolSearch
activation across process restart, duplicate file references across trimmed
inputs, file drift, forced finalization with expired memory and a resumed
over-budget prompt followed by an independent small Turn. Reuse existing
suites and keep each observation at the layer that can detect it.

## Prior evidence and cost baseline

The discarded implementation proved feasibility with a live PDF, repeated
questions across two batches, a reopened journal and a real Server restart.
These observations are comparison data only. Repeat them after the rewrite.

| Workload | Wait | Encoded reference bytes | Cumulative bytes |
| --- | ---: | ---: | ---: |
| Short questions | 1 | 3,080 | 3,080 |
| Short questions | 10 | 12,498 | 77,873 |
| Short questions | 50 | 54,620 | 1,441,287 |
| 68,000 additional ASCII characters per question | 24 | 1,907,985 | 25,380,476 |

The counts exclude event data, pages and WAL traffic. Across eleven local
debug databases, median registration, settlement and lookup took 2.23,
8.29 and 1.27 ms at 54,620 bytes and 49.46, 42.80 and 26.92 ms at
1,907,985 bytes. These figures exclude model and HTTP time.
