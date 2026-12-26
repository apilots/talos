# Account identity and Session targeting

[Design](design.md) · [CLI and Talos Skill](commands.md) · [Acceptance](verification.md)

## Decision

A publish command needs an authenticated user or system caller, one
Session reference and the selected bytes. The [SDK](gateway.md) defaults
to the launching host. The Gateway checks the [credential](authentication.md)
and resolves the Talos or native ACP Session ID within its allowed scope.
A Session ID conveys no access.

```text
Agent uses the Talos Skill
  -> talos artifacts publish --session s7 -- ./report.pdf
  -> SDK GatewayClient: artifact/publish(target, metadata, bytes)
  -> selected Gateway authenticates the caller
  -> Service resolves the Session, checks policy and records the delivery
```

## What Talos knows today

- **Account.** The [current clients](authentication.md#what-existing-clients-do)
  establish an authenticated actor differently. Never ask a model to
  read or copy credentials.
- **Talos ID.** [AgentContext](../../talos-rs/crates/common/agent-protocol/src/context.rs#L55)
  carries the Talos Session and Turn before prompting. The
  [current prompt builder](../../talos-rs/crates/agent/provider-acp/src/prompt/mod.rs#L16)
  does not promise model-visible IDs.
- **Native ID.** [Session creation and resume](../../talos-rs/crates/agent/provider-acp/src/session.rs#L175)
  already relate the Talos key to the ACP Session. The
  [binding key](../../talos-rs/crates/agent/provider-acp/src/binding.rs#L16)
  contains provider, Workspace, owner, optional Agent and Talos Session.
  [Binding.session_id](../../talos-rs/crates/agent/provider-acp/src/binding.rs#L151)
  holds the native ID. These two IDs are not interchangeable.
- **Process.** [Provider selection](../../talos-rs/crates/agent/harness/src/lib.rs#L44)
  permits shared instances. [Connection reuse](../../talos-rs/crates/agent/provider-acp/src/lib.rs#L102)
  and [native routing](../../talos-rs/crates/agent/provider-acp/src/connection/routing.rs#L201)
  allow multiple Sessions on one adapter process. The current
  [launch environment](../../talos-rs/crates/app/talos-base/src/assembly/factory.rs#L119)
  belongs to the provider. A process-wide Session variable set there can
  send another conversation's file to the wrong Session.

## Environment and provider support

The host supplies [the local endpoint](gateway.md#local-default) at
the actual child launch boundary. Kernel, Claude Code, Codex and Agy
use the same contract. Only the SDK consumes the values.

| Launch host | Host-owned environment for the Talos Client |
| --- | --- |
| Desktop, TUI or Exec | `TALOS_GATEWAY_URL` |
| Talos Server | `TALOS_GATEWAY_URL` and `TALOS_SYSTEM_TOKEN` |

Clear inherited and configured copies first. Keep both values stable for
the lifetime of the issuing runtime. Relaunch adapters on host replacement.
Do not add these values to the static Skill, Agent config or provider cache.

- **ACP.** [Provider defaults](../../talos-rs/crates/app/talos-base/src/assembly/factory.rs#L87)
  supply PATH. [ACP setup](../../talos-rs/crates/agent/provider-acp/src/lib.rs#L214)
  currently copies the environment for both launch and
  [inspection](../../talos-rs/crates/agent/provider-acp/src/inspect.rs#L143).
  Set the host values only for the actual adapter launch. Keep inspection,
  provisioning and unrelated processes clean.
- **Kernel.** The [sandbox compiler](../../talos-rs/crates/action/tools-sandbox/src/manager.rs#L305)
  filters `TALOS_*` and secrets. Add the host values to authorized tool
  shells after filtering and before preparing the platform command.
  [Bubblewrap](../../talos-rs/crates/action/linux-sandbox/src/launcher.rs#L123)
  clears its environment and reconstructs it from the compiled request.
  Setting variables only on the outer process loses both. Apply the same
  selection to unsandboxed shells. Keep the general filter unchanged.

The injected URL cannot grant network access. Respect [sandbox policy](verification.md#sandbox-support).
If a required value is missing or a policy denies access, report that
publication is unavailable. Never read the Server operator's Home.
All descendants with access to the token share [system authority](authentication.md#session-ownership).

### Explicit Session reference

Never inject or read Session or Turn IDs via the environment,
even for a dedicated process. Kernel and every ACP adapter use the
same [target flags](commands.md#session-selection).

When both the Talos Skill and publication are enabled, the host supplies
one example in the current model context for all four harnesses.
Use the executing `AgentContext.session.session_id` directly, for example
`talos artifacts publish --session s7 -- ./report.pdf`. Never copy an
example from a prior message, the static Skill or a parent Session.

- **Kernel** uses the [execution Session](../../talos-rs/crates/agent/provider-kernel/src/execution.rs#L202)
  in the per-Turn model instructions. Supplying a tool selector with an
  ID alone does not make it visible to the model.
- **Claude Code, Codex and Agy** use the same [ACP prompt builder](../../talos-rs/crates/agent/provider-acp/src/prompt/mod.rs#L15).
  Add a separate host context block after constructing user input.
  Exclude it from [title selection](../../talos-rs/crates/agent/provider-acp/src/connection/handle.rs#L118),
  user-visible transcripts, Talos replay and cached Workspace instructions.
  Refresh on every Turn, resume and fork. If the provider retains older
  history, mark only the current block authoritative.

Children need their own authorized binding. Withhold the example and
reject new writes for an unbound child. Never substitute the tree root.
Keep `--acp-session` for callers that independently know the exact native
binding. No model needs to discover it or infer it from a thread ID.
Without a target the CLI returns a usage error.

## Server-side resolution

1. Authenticate through the selected Gateway. Accept exactly one typed
   [target](commands.md#session-selection). For a user call, restrict lookup to the
   authenticated account. For a system call, restrict it to the issuing
   Server's trusted execution scope and derive the account from the saved
   Session owner. Check for a [prior submission](#admission-and-settlement)
   before active lookup. Steps 2–5 apply to new submissions. Reject a new
   publish if the active Turn belongs to a different runtime, even with
   a shared Talos Home.
2. For a Talos ID load the authorized Session directly. For an ACP ID
   resolve an exact native binding in that scope, optionally narrowed by
   provider ID. Check current Workspace, provider kind, bound Agent, Session
   generation and binding identity. Require a single valid mapping.
   On ambiguity return a conflict with no candidate list. Ask for an
   explicit Talos ID. Never guess by latest activity or fall through to
   the other ID namespace.
3. Apply the same authorization to both forms. Require the right to submit
   outputs to the target, including Project and Session restrictions.
   Read-only visibility is insufficient. Return the same safe error for
   inaccessible and unknown targets. No special approval for ACP or
   Project membership. Respect any existing deny or approval decision.
4. Use [Steer targeting](../../talos-rs/crates/orchestration/service/src/turns/tools/send.rs#L361).
   A new publish names only the Session. At first admission Service binds
   its single eligible running Turn and generation. A fresh request first
   received after a Turn change belongs to the new running Turn. Reject
   missing, waiting, cancelling or sealing executions. Never inject user
   input, queue a message or start a Turn for an upload. A retry stays
   bound to the original receipt even across a Turn change.
5. Derive owner, Project ID or NULL, associated Agent and any Work binding
   server-side. Recheck current authorization, generation, native mapping
   when applicable and Turn before publishing. Account changes, clear,
   deletion, native rebinding or cancellation cannot retarget a request.

### Reuse existing bindings

The [SQLite table](../../conf/migrations/sqlite/0001_init.sql#L222) indexes
the Talos ID. The native ID is inside `binding_json`. The
[adapter bridge](../../talos-rs/crates/app/talos-base/src/assembly/binding.rs)
and [Store](../../talos-rs/crates/orchestration/store/src/execution/native_bindings.rs)
currently provide forward lookup. Reverse resolution is proposed work.

For v1, narrow the search to eligible active Session bindings in the
caller's authorized scope on the owning runtime, then use the binding owner's
decoder for exact matches. Bound the candidate set and fail on overflow
rather than choosing a partial match. Do not scan historical JSON on each
upload. A future reverse index must follow the same create, resume, fork,
replace, clear and delete lifecycle. A fork targets its own current native
ID, never the recorded parent. Neither lookup belongs in the CLI.

### Admission and settlement

A separate CLI process sends a single request to the live Gateway.
All persistence and Turn settlement happen in the owning Service. There
is no CLI access to the execution store. Follow FEAT-069's commit protocol.

1. **Replay or reserve.** Index requests by authenticated caller scope
   (user account or issuing Server authority), owning Computer and
   `clientRequestId`. Derive scope from authentication before resolving
   any live binding. Persist the original typed reference, resolved owner,
   canonical Session, generation, binding, Turn, metadata and body digest.
   On a hit, reauthorize against that saved target. An exact match returns
   the prior receipt even after settlement, with no active ACP lookup.
   Report pending for an in-flight reservation. Reject conflicting reuse
   or lost access without disclosing the saved target. Never admit a
   second write on replay. On a miss, resolve and reserve atomically
   against the running execution. Concurrent duplicates share one record.
2. **Prepare** through FileService outside a database transaction. A Store
   transaction records the digest, private File and receipt and marks the
   submission ready only if the Turn admission record is still `active`
   with the same execution owner, Session, generation, Turn and binding.
   Recheck authorization. Only this committed transition permits `accepted`.
3. **Seal** by transitioning that same admission record from `active` to
   `sealing` and freezing the ordered ready set atomically. If preparation
   wins, settlement must account for that receipt. If sealing wins, a late
   writer gets a stale-target error, retires its private staging object and
   cannot return `accepted`. Do not hold this transaction during file I/O.
4. **Publish** on successful terminal commit after revalidation. Surface
   per-item failures. Failure or cancellation releases pending objects.
   An accepted submission is pending until the saved revision is visible.
   Crash recovery uses the same durable records and never reopens a sealed
   Turn to admit late writes.

## Authorization limits

A user token restricts publication to authorized Sessions of that account.
A shared system token can target any eligible Session in its trusted
Server scope, even a different owner's. The saved owner determines File
ownership. The system actor remains distinct in authorization and audit.
The Session reference selects the destination.
It does not prove which executable authored the bytes. Record
`sessionPublish` and the selected context. Leave `toolCallId` empty
without independent evidence. Never use this API as proof of peer identity,
Work completion or higher privileges.

The CLI reads only the file its OS and sandbox allow. The server receives
bytes and applies upload policy. It cannot prove source provenance from a
filename. If policy requires provenance the request cannot establish,
deny the operation. Never expose an API that opens arbitrary server paths.
Record a Server system call as such. Never pick an operator account or
another home if credentials are unavailable.
