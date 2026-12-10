# Session ownership

Status: active

Related request: [Issue #152](https://github.com/apilots/talos/issues/152)

Investigation baseline: `b2f23a6b0d526fe392a5f94fee736b511631992e`

## Execution contract

A Session ID identifies one conversation on its saved execution Computer. Requests from Desktop, TUI, CLI and remote clients use that same ID and Workspace. If the Computer is offline, execution is unavailable until it returns. A client opening the conversation does not change where it runs.

Any number of clients, including multiple TUIs, can open the Session. Opening or switching views does not reserve the next Turn. The process that admits a Turn on the execution Computer holds the Session lock through execution and settlement. A competing client receives `SessionHeld` before it can start a Turn or enqueue input for the active Turn. Closing a viewing client leaves that Turn running. Other Sessions can run concurrently.

After settlement any client can submit the next Turn, even while the previous client is still open. A Turn waiting for user input keeps its durable continuation; an authorized client can respond to it without starting a different Turn. Remote commands use the same admission checks on the execution Computer.

## Implementation

- All local entry points use the same per-Session OS lock at `{data_dir}/worker/session-locks/{sha256(session_id)}.lock`. The holder's kind, PID and hostname explain conflicts. Multiple processes of the same kind still compete for the lock.
- Opening a view can select the Session for a foreground automation scanner. Selection does not take ownership. Desktop and resident services check Sessions with active Goals or Loops, TUI and foreground Goal/Loop commands scan their selected Session, and one-shot commands do not scan. Ordinary Sessions publish their own Turn events. A retry with the same request ID can recover the committed Worker result for that Session even if its original process exited before publishing the terminal event.
- If an executing process dies, the OS releases its lock. Under that lock the next process verifies the durable Session, generation and Turn before settling interrupted work. It preserves a waiting continuation and never resubmits the interrupted input.
- Processes sharing a home serialize migrations and destructive storage maintenance. These storage locks protect shared files and checkout mutations independently of which client can submit a Turn.

## Automation and CLI behavior

- **Missed Loop occurrence.** A model decision accepted for a running Loop is durable and takes effect only after normal terminal settlement. Each admitted occurrence records the exact Turn pending settlement. The scanner reconciles its durable terminal fact when no local operation is settling it. A claimed deadline lost before admission is not replayed. An active Loop with no schedule, running turn, queued occurrence, or pending settlement gets the next interval. Fixed mode uses its configured duration and model-decided mode uses one minute.
- **`talos exec` contract.** `--request-id` is the session-scoped `client_request_id`. Retries reuse the original `--session`. The server's existing idempotency record still returns the original turn; exec does not create a second turn and prints that turn's terminal result when the stream replays it. Exit 3 prints `WAITING_FOR_INPUT` with `session`, `turn`, and the JSON `AgentPendingInput`. A final stdout line is `{"sessionId","turnId","status"}` with `status` of `completed`, `failed`, or `waiting`. `--trajectory` stays JSON `null` while waiting, because waiting is not terminal. Exit codes: `0` completed, `1` execution failed, `2` invalid arguments, `3` waiting, `4` session held. Exec prints the public `ApiError` message, not the debug error.

## Error

`ErrorCode::SessionHeld`, with localization `{sessionId, ownerKind, pid, host, since}`. Clients branch on the code and those fields. The English message names the session, kind, pid, host, and since time.

## Out of scope

Cross-host or NFS locks, splitting Server and Worker ownership, Telegram, a general inbox, replaying a missed Loop occurrence, and writing a partial trajectory on exit 3.

## Verification

The shared-home E2E runs independent app-server processes against a loopback model. It holds one Turn open while a second client views it, attempts competing input and completes a Turn in another Session. After the first Turn settles, the second client submits immediately. Both clients must see the same Turn IDs and messages. The same scenario checks graceful viewer shutdown and takeover after the executing process dies.
