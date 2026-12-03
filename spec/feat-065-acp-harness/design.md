# Third-party Agent Harnesses through ACP

Status: proposed; pending human review. Requirement 2 is independently deliverable.

## Outcome and scope

Worker can route Agent execution to Antigravity, Codex and Pi through ACP V2,
alongside the built-in Kernel route. A definition is a persistent identity and route,
not a promise of one resident process. User accounts are already authenticated.
This requirement owns execution adaptation, not Personal Agent management UI or a
second definition store. It can be exercised through existing configuration and
Worker Session APIs independently of requirement 1.

## Layers and modules

| Module / layer | Owns | Boundary |
| --- | --- | --- |
| Product / Server | Ordinary Agent selection, authorization and routing | Existing management / Session SDK and Worker transport |
| Worker composition | Resolve definition, effective workspace and project cwd | Existing typed configuration and execution context |
| Harness | Admission, scheduling, Session ownership, controls and canonical commits | Existing Provider SPI and Session handles |
| ACP Provider base | Protocol mapping, private native bindings and process ownership | Typed Provider operations; official ACP SDK |
| Provider presets | Command and genuinely provider-specific configuration | Base configuration and narrowly scoped mapping |
| External ACP Agent | Native execution and protocol responses | Negotiated ACP V2 |

ACP Provider is a peer of Kernel Provider. Protocol DTOs, vendor IDs and process
handles remain private to the adapter. Neither Harness nor Server branches on
vendor names. The shared base is not another manager, journal or protocol stack.
Presets do not duplicate common ACP lifecycle and mapping logic.

## Standard contracts

Reuse the existing Provider, Session, errors, event and resource contracts. Extend
an owning API only for a concrete missing operation, together with its real caller.
No catch-all JSON options, JSON-encoded ModelRef IDs, separate native Service APIs
or provider-specific frontend RPCs are introduced.

| Public capability | Provider responsibility |
| --- | --- |
| Catalog, model and configuration selection | Typed choices and applied values; map exact native identifiers privately |
| Session create/resume/fork and history | Negotiate support, preserve exact bindings and expose explicit native-history operations |
| Prompt and output | Map acceptance, foreground completion, ordered content updates and registered resources |
| Approvals and permissions | Map request identity, choices and cancellation; preserve explicit user intent |
| Background work and terminal | Report supported tracking, terminal output and exact work controls |
| Cancel, status and usage | Keep foreground, work-item and Session scopes distinct; report only observed facts |

The upper product exposes one selection interaction. Kernel keeps its established
model semantics. Native catalog/config differences are normalized at Provider
through the smallest typed extension justified by negotiated capabilities; they do
not force replacement of every Kernel client or published receipt contract.
Model changes and dependent configuration are acknowledged by the provider before
execution. A local draft is not a peer acknowledgement; capability discovery must
not create Sessions or send prompts as a hidden preview operation.

Title generation and memory remain existing Talos capabilities unless a concrete
Provider operation is required. Kernel ChatMessage callbacks and LLM internals do
not become a generic ACP contract merely to unify implementations.

## Lifecycle and communication

Worker supplies authenticated identity, AgentRef, effective Agent workspace,
project cwd and configured permission intent. Provider adapts these inputs to ACP;
it does not derive another workspace scheme or query upper-layer services.

A lazy connection may serve multiple native Sessions for one definition. Sharing
is an internal strategy, not a public lifecycle guarantee. Provider owns the SDK
connection/process; existing Harness Session ownership protects work that remains
active after a foreground Turn. A Session close must not terminate another Session.
Use existing cancellation/task ownership and SDK cleanup, without a second registry.

Native setup drains ordered updates and permission requests without blocking the
protocol dispatcher on another peer response. Prompt acknowledgement means
acceptance; observed activity/idle determines completion. An earlier idle event
cannot complete a newly admitted Turn. Foreground cancellation does not cancel
unrelated approvals or background tasks. Exact work-item cancellation is available
only when the protocol/provider supports that scope.

## Storage and canonical history

Talos path/configuration owners supply the Agent root and independent project cwd.
All observed execution progress, outcomes, approvals, usage and registered output
references flow through Harness to existing canonical Talos persistence, including
updates after foreground completion. Product history reads those records.

Native Session IDs and recovery bindings are private, durable, permission-scoped
adapter state using existing storage facilities. Resume failure is explicit; it
never silently creates a new Session. Native history/replay is a separate supported
operation, not automatic import into Talos history or fabricated Turn provenance.
Workspace changes do not migrate user project files.

## Capability and error policy

Protocol support and vendor implementation support are negotiated separately.
Unknown, unsupported and unavailable have distinct typed meanings. Unsupported
operations fail at Provider with a typed capability error; no successful empty
result, guessed permission or fallback to Kernel. Unset permission intent is distinct
from an explicit policy that cannot be honored.

The capability inventory covers all existing Kernel-facing operations: text and
rich output snapshots, resources, configuration, model selection, Sessions,
resume/fork, native history, approvals, work tracking, terminal, scoped cancellation,
status and usage. Rich snapshot replacement must remove obsolete content through
a canonical operation, rather than retaining stale attachments.

Subscription, account validity, quota and model availability are exposed only when
reported by the peer. A listed model does not prove remaining quota or account
health. Login automation and invented subscription inference are excluded.
Errors retain the unified TalosError / ApiError contract and single reporting owner.

## Delivery and verification boundary

Use the official Rust SDK with a pinned protocol-V2 feature/schema combination;
SDK major version is not ACP protocol version. Recheck the supported pin during
implementation. Do not handwrite an alternative wire protocol or assume a vendor
supports V2 because its command contains ACP.

First verify the production Worker/Provider path against simulated ACP processes:
setup, output, approvals, independent Sessions, background work, exact cancellation,
terminal and cleanup. Then verify each preset through low-cost integration checks.
Every capability must end as supported with evidence or explicitly unsupported by
protocol/vendor, with no silent omission. Real vendor prompts require the separately
scheduled integration phase and minimal model/token use.
