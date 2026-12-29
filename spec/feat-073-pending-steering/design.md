# Pending steering in the conversation

**FEAT-073 · Draft** · [WebUI #395](https://github.com/apilots/talos/issues/395) · [Baseline 613d86b96](https://github.com/apilots/talos/commit/613d86b9687b0f8cb5276ce59c2b2927cd0b10bc)

A steer belongs to the **current Turn**. Once accepted, it waits for the next
conversation model request that includes it. The user can withdraw just that
message until the runtime commits that request for dispatch. A stalled tool or
compaction can keep the message pending indefinitely.

## What the user sees

Use the existing right-aligned [user bubble](../../talos-app/web/src/widgets/message-list/UserInputMessage.tsx)
in the conversation history. Each pending message has its own muted header
immediately above the bubble. Keep the activity rail, bubble width, attachments,
copy and timestamp behavior. Keep ordinary follow-ups in the composer queue.

Leave compaction UI unchanged. [Manual compaction](../../talos-app/web/src/pages/chat/useSessionCommands.ts)
reports progress above the composer. [Automatic compaction and trimming](../../talos-app/web/src/widgets/message-list/context-compaction/ContextCompactionTimelineItem.tsx)
appear as system activity in the timeline. Preserve independent system notices.
None of these signals can establish delivery.

~~~text
  Running Bash · pnpm --dir talos-app check:repo

                              ↳ Waiting for next model call   ⋯
                             ╭────────────────────────────────╮
                             │ Check the mobile layout first. │
                             ╰────────────────────────────────╯

                              ↳ Waiting for next model call   ⋯
                                     ╭────────────────────────╮
                                     │ Wait before committing.│
                                     ╰────────────────────────╯
~~~

Use a small direction arrow, 12–13 px muted text and an always visible overflow
button accessible by keyboard and touch. Open the existing DropdownMenu above
the trigger when space permits. Give the trigger a localized name associated
with its message. Keep pending rows outside collapsed tool groups. Announce a
transition once, preserve the scroll anchor and move focus to the next trigger
or composer when a keyboard action removes its target.

| State | Web presentation | Permitted action |
| --- | --- | --- |
| Submitting | Existing send feedback until the server accepts the input | Preserve the draft on rejection. Reconcile an unknown result with the same request ID. |
| Pending | ↳ 等待下一轮模型调用 ··· / Waiting for next model call | 撤回此消息 / Withdraw message |
| Withdrawing | 正在撤回… / Withdrawing… on this row only | Disable repeat clicks on this ID. Keep the bubble until confirmation. |
| Delivered | Keep the original bubble and remove the header in place | If a withdrawal lost the race, announce “消息已送达，无法撤回” / “Already delivered. This message can no longer be withdrawn.” |
| Withdrawn | Remove this bubble on all clients | Confirm briefly on the initiating client. Preserve any newer draft. |
| Turn ended before dispatch | Keep an explicit “未送达，本轮已结束” / “Not delivered. Turn ended.” annotation on the unconsumed input | Allow copying. Never resubmit automatically. |

A failed withdrawal keeps the row until reconciliation. On a timeout, retry
the same operation or reload state. Disconnecting, cancelling a fetch, seeing
a tool result, a new token, or elapsed time cannot confirm delivery.

## Blocking and ordering

| Execution point | New submissions | Previously admitted steers |
| --- | --- | --- |
| Tool running, including a stalled tool | Apply the existing send policy and dynamic input checks | Remain visible and individually withdrawable |
| Automatic or manual context compaction | Respect the submission barrier for direct sends, Steer, queue promotion, start and slash commands. Retain draft and attachments. | Keep each pending row and allow withdrawal independently of the blocked operation |
| Compaction completes | Restore normal eligibility. Leave unsent drafts untouched. | Continue waiting until included in a conversation request |
| Waiting for a required user action | Preserve the existing action-response route and admission policy | Carry pending IDs across suspension and resume |
| Conversation request committed for dispatch | Later accepted inputs target the following request in this Turn | Remove the marker only for the IDs in this request |

Compaction is a barrier. Order its start against input admission on the owning
runtime. An earlier admission survives the barrier. Reject a later attempt
with a typed conflict even from a stale client. Never implicitly enqueue it.
Allow the existing stop control and explicit withdrawal during the barrier.
Neither operation submits a new instruction. Manual compaction on an idle
Session creates no steering target. A summarization model call cannot consume
a steer.

[sendTurn and sendText](../../talos-app/web/src/features/chat/hooks/useChatSession.ts)
already check active compaction for normal sends. [Session commands](../../talos-app/web/src/pages/chat/useSessionCommands.ts)
also check it. Ensure [queue promotion](../../talos-app/web/src/features/chat/hooks/useSessionMessageQueue.ts)
respects the same barrier, including after asynchronous preparation. Retain ordinary queue
editing, deletion and ordering. A rejected promotion leaves the original item
in place. Successful promotion consumes that exact queue entry once and shows
one pending bubble using its ID. Withdrawal never requeues it.

## Proposed Gateway contract

Extend the [typed Turn API](../../talos-rs/crates/common/agent-api/src/turn_api.rs)
on the Session's bound Computer. Scope operations to the authorized owner,
current history generation, exact Session, Turn and message. Reject foreign
IDs, initial prompts, automation triggers, delegated inputs, action responses
and ordinary queued messages. Enforce these checks on the server before
returning data or replaying an operation.

- Keep `turn/input` and `POST /v1/turns/input` for direct and promoted steers.
  Supply a stable nonempty `clientRequestId` for each submission. The receipt
  binds identity and message ID. It proves admission only. Replaying a receipt
  cannot recreate a withdrawn input or overwrite a newer state.
- Advertise a separate `pendingSteering` capability on supported active Turns.
  Include a revision and ordered pending records in the
  [active snapshot](../../talos-rs/crates/common/agent-api/src/event.rs) read by
  `session/active_turn`. Each record carries `messageId`, `input`, `createdAt`
  and a stable timeline position (admission event sequence). Keep the existing
  `pendingInput` field for required user actions.
- Publish ordered, replayable steering changes for admission, withdrawal,
  dispatch and undelivered settlement through the Session timeline. Bind each
  change to identity, revision and message ID. Dispatch also carries the
  conversation round. Read the snapshot at its matching event cursor and
  subscribe after it. Reconcile gaps from a fresh snapshot. Retain undelivered
  annotations in completed history separately from model-visible messages.
- Add `turn/withdrawInput` and `POST /v1/turns/input/withdraw` with
  `{ identity, messageId, clientRequestId }`. Return
  `{ identity, messageId, revision, outcome }` with `withdrawn`,
  `alreadyWithdrawn`, `alreadyDelivered` or `turnEnded`. Replay an identical
  request idempotently. Reject conflicting reuse. Resolve a late request from
  the stored outcome, even after the active Turn disappears.
- Regenerate Gateway schemas and TypeScript with `just gen-app-protocol`.
  Cover HTTP, app-server and the browser/desktop SDKs. Gate new event variants
  on protocol support. Older clients can continue consuming canonical messages.
  Older servers and providers without a reliable dispatch boundary retain
  current behavior without a speculative withdrawal control.

Use [row identity](../../talos-app/web/src/features/chat/hooks/rowIdentityLedger.ts)
to bind local submission, receipt and server row. Order pending rows at the
admission position, even when a tool continues to emit progress. Track
multiple IDs independently of the single initial-prompt placeholder. Merge
the delivered user message into the same row by ID. Apply the winning revision
once, including when events arrive before acknowledgements or a stale snapshot
arrives after withdrawal. Never match by text or attachment name. Clear
pending state across account, Computer, Session or generation changes.

## Runtime delivery boundary

Today [Harness](../../talos-rs/crates/agent/harness/src/invocation/input.rs)
persists completed user message facts at admission. The
[Kernel adapter](../../talos-rs/crates/agent/provider-kernel/src/execution.rs)
acknowledges input when draining the channel. The
[model loop](../../talos-rs/crates/agent/kernel/src/general_turn/loop_run.rs)
can drain before budget enforcement, attachment resolution, a final-answer
continuation or a user-action wait. All of these can precede the next model
request. The current [input type](../../talos-rs/crates/agent/kernel/src/input.rs)
also drops message identity.

1. **Admit.** Under the existing admission barrier, store the input, its
   order and idempotency result durably as pending. Publish the timeline
   position immediately. Use the existing queue reservation for promotion.
   Keep pending data outside canonical user-message completion, working
   context, summaries, automation authorization and fork/retry inputs.
2. **Prepare.** Pass IDs through the inbox and suspended Turn state. Stage a
   candidate request from the ordered pending set against a copy of the
   committed context. Exclude pending content from maintenance prompts.
   Run attachment authorization, budgeting and tool work outside the critical
   section. Never hold an admission reservation while waiting on a tool or
   compaction. Preserve the final-answer check for late arrivals.
3. **Resolve the race.** Withdrawal and dispatch use the same short transaction
   on the owning runtime. Withdrawal changes only a matching pending ID to
   withdrawn. At the last safe point before executing a conversation step,
   revalidate Turn, compaction barrier, candidate IDs and revision. Rebuild
   from committed context on a mismatch, including any derived attachments,
   tool uploads, trimming and prompt data. Commit the included IDs, canonical
   user messages, checkpoint and delivery facts together in admission order.
   Publish them before assistant deltas for that round. If every continuation
   was withdrawn, recheck normal completion without forcing another call.
4. **Dispatch.** Send the committed request. Delivery means the input is
   irreversibly included in that model request. It makes no claim about
   remote inference success. Never roll back to pending on transport failure
   or automatically replay a possibly sent request after restart. Preserve
   the committed IDs across transport retries. Handle withdrawal as a normal
   disposition in the [delivery channel](../../talos-rs/crates/agent/core/src/provider.rs)
   so dropped deliveries cannot trigger a Turn failure.
5. **Settle.** Atomically mark remaining pending records undelivered when
   the Turn ends without another request. Keep terminal outcomes for
   reconciliation and idempotency under existing Session retention and clear
   rules. Restore pending IDs only with the original recoverable Turn.
   Preserve a single stable admission position for each delivered message
   in live and historical views.

Start with Kernel. [ACP](../../talos-rs/crates/agent/provider-acp/src/session/turn.rs)
may forward prompts immediately and acknowledge them asynchronously. Enable
this capability only when the adapter can guarantee the same withdrawal and
dispatch semantics. Existing dynamic input support alone is insufficient.

## Acceptance checks

- Block a tool with a deterministic barrier. Admit A and B, withdraw A from
  a second client, then release the tool. Assert one ordinary queue item
  remains unchanged and only B appears once in the next model request.
- Admit two inputs before compaction. Stall compaction after an inbox drain.
  Reopen the Session, withdraw one and attempt a new send, slash command and
  queue promotion. Verify retained drafts, unchanged queue and no new inputs.
  Release compaction. The survivor remains pending until dispatch. Inspect
  both the summary request and the next conversation request.
- Race withdrawal against dispatch in both orders, including duplicate
  requests, identical text, file-only inputs, lost replies, untrusted IDs,
  stale snapshots and an event before its receipt. Check the actual model
  payload and that the Turn continues.
- Cover waiting/resume, all steers withdrawn after a final answer, a terminal
  failure before dispatch, restart, clear, fork and retry. Verify withdrawn
  content cannot affect a later model request or [automation authorization](../../talos-rs/crates/orchestration/store/src/execution/automation/facts.rs).
- Exercise light/dark desktop and narrow WebUI, keyboard and touch. Verify
  each bubble appears once, tool progress stays visible and a pending steer
  never occupies a slot in the composer queue.
