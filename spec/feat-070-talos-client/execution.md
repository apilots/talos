# Account identity and Session targeting

[Design](design.md) · [CLI and Talos Skill](commands.md) · [Acceptance](verification.md)

## Decision

A publish command needs an authenticated user or system caller, one
Session reference and the selected bytes. The [SDK](gateway.md) defaults
to the launching host. The Gateway checks the [credential](authentication.md)
and resolves the Talos or native ACP Session ID within its allowed scope.
A Session ID conveys no access.

```text
Agent activates the built-in artifacts Skill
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
  [binding key](../../talos-rs/crates/common/agent-protocol/src/acp_binding.rs#L14)
  contains provider, Workspace, owner, optional Agent and Talos Session.
  [Binding.session_id](../../talos-rs/crates/common/agent-protocol/src/acp_binding.rs#L78)
  holds the native ID. These two IDs are not interchangeable.
- **Process.** [Provider selection](../../talos-rs/crates/agent/core/src/lib.rs#L44)
  permits shared instances. [Connection reuse](../../talos-rs/crates/agent/provider-acp/src/lib.rs#L102)
  and [native routing](../../talos-rs/crates/agent/provider-acp/src/connection/routing.rs#L201)
  allow multiple Sessions on one adapter process. The current
  [launch environment](../../talos-rs/crates/app/talos-base/src/assembly/factory.rs#L119)
  belongs to the provider. A process-wide Session variable set there can
  send another conversation's file to the wrong Session.

## Environment and provider support

The host supplies [the local endpoint](gateway.md#local-default) at
the actual child launch boundary. Kernel, Claude Code, Codex, Agy and Pi
use the same contract. Each receives the host's `TALOS_HOME` so the SDK can
verify the local registration and TLS certificate for that profile.

| Launch host | Host-owned environment for the Talos Client |
| --- | --- |
| Desktop, TUI or Exec | `TALOS_GATEWAY_URL` |
| Talos Server | `TALOS_GATEWAY_URL` and `TALOS_SYSTEM_TOKEN` |

Attach before starting background work that can launch a shared adapter.
Clear inherited and configured copies first. Keep both values stable for
the lifetime of the issuing runtime. Relaunch adapters on host replacement.
Do not add these values to the static Skill, Agent config or provider cache.

- **ACP.** [Provider defaults](../../talos-rs/crates/app/talos-base/src/assembly/factory.rs#L87)
  supply PATH. [ACP setup](../../talos-rs/crates/agent/provider-acp/src/lib.rs#L214)
  keeps a credential-free template for launch and
  [inspection](../../talos-rs/crates/agent/provider-acp/src/inspect.rs#L143).
  Add host credentials only when starting the managed adapter. The SDK
  inherits process variables, so mask reserved inherited values before
  supplying the issuing host values. An empty masked system token with
  a pinned origin permits personal authentication only on a verified
  personal Gateway. Keep inspection and provisioning clean.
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

Only when the built-in `artifacts` Skill is active and publication is
available does the host supply a current command example.
Use the executing `AgentContext.session.session_id` directly, for example
`talos artifacts publish --session s7 -- ./report.pdf`. Never copy an
example from a prior message, the static Skill or a parent Session.

- **Kernel** uses the [execution Session](../../talos-rs/crates/agent/provider-kernel/src/execution.rs#L202)
  in the per-Turn model instructions. Supplying a tool selector with an
  ID alone does not make it visible to the model.
- **Claude Code, Codex, Agy and Pi** use the same [ACP prompt builder](../../talos-rs/crates/agent/provider-acp/src/prompt/mod.rs#L15).
  Add a separate host context block after constructing user input.
  Exclude it from [title selection](../../talos-rs/crates/agent/provider-acp/src/connection/handle.rs#L118),
  user-visible transcripts, Talos replay and cached Workspace instructions.
  Refresh on each activation, including after resume or fork. If the provider retains older
  history, mark only the current block authoritative.

Children need their own authorized binding. Withhold the example and
reject new writes for an unbound child. Never substitute the tree root.
Keep `--acp-session` for callers that independently know the exact native
binding. No model needs to discover it or infer it from a thread ID.
Without a target the CLI returns a usage error.

## Server-side resolution

1. Authenticate at the selected Gateway. Check the typed
   [target](commands.md#session-selection) and [prior request](#publication-and-replay)
   before any new resolution. Scope a user call to that account and a
   system call to the issuing Server's local Computer.
2. For a new request, load the persisted Talos Session by ID or resolve
   exactly one current ACP binding, optionally narrowed by provider.
   Verify Workspace, provider, bound Agent, generation and binding identity.
   Report ambiguity without listing candidates. Require an explicit Talos
   ID to disambiguate. Never guess by activity, parent or another namespace.
3. Check Session write access, Project ownership and configured upload
   policy against the saved owner. Unknown and inaccessible targets share
   the same safe error. A child needs its own writable persisted Session.
   Use existing permissions without adding an ACP confirmation.
4. Pin the canonical Session, generation, owner, Project ID or NULL and
   verified associations. Revalidate these and any native mapping at the
   publication commit. Clear, deletion and rebinding cannot redirect a write.
   The host must be reachable. Session eligibility is independent of its
   Turn state, including before a first Turn, during a wait and after exit.
5. Archive without calling Steer, scheduling work, starting a Turn or
   appending history. Public uploads carry no evidence of a particular
   Turn. Leave `turnId` and `toolCallId` null even during generation.

### Reuse existing bindings

The [SQLite table](../../conf/migrations/sqlite/0001_init.sql#L222) indexes
the Talos ID. The native ID is inside `binding_json`. The
[adapter bridge](../../talos-rs/crates/app/talos-base/src/assembly/binding.rs)
and [Store](../../talos-rs/crates/orchestration/store/src/execution/native_bindings.rs)
provide forward lookup. For reverse lookup, index the native ID as a
virtual SQLite column. Verify candidates using the same [binding decoder](../../talos-rs/crates/common/agent-protocol/src/acp_binding.rs) as the ACP provider.

Provide indexed reverse lookup over current durable bindings, including
idle Sessions. Extract the native ID with the provider's decoder. Populate
existing bindings during upgrade or a bounded initialization pass before
enabling native lookup. Maintain the mapping with binding save, replacement,
clear and deletion. A fork gets its own binding. Verify the exact match in
the authorized scope before use. Keep native decoding out of the CLI.

### Publication and replay

Use the [FEAT-069 commit protocol](../feat-069-session-artifacts/persistence.md#commit-protocol)
in the owning Service for every host. A separate CLI process makes one
public call. The Store records one operation per authenticated scope,
Computer and `clientRequestId`. Use the user account or stable issuing
Server authority as scope. Never persist a bearer secret as identity.

- For an existing request, reauthorize the pinned Session and revision
  using current credentials. Compare the original typed target, metadata
  and bytes. Return the committed result for an exact match even if the
  original ACP binding has since changed. No fresh native search, new
  File or fallback to another generation. A concurrent duplicate can
  wait or receive a retryable error with the same request ID.
- For a new request, reserve the authorized target, stream into a private
  File and commit the File, revision, Session occurrence and replay result
  together. Return `published` only after commit. A lost response can be
  retried with the same ID. An interrupted upload is recovered by the
  publication path. Turn progress, failure and cancellation have no role
  in commit, recovery or cleanup.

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
