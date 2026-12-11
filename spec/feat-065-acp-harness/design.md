# Third-party Agent Providers through ACP

Status: proposed; pending maintainer review.

## Outcome

Run Codex, Antigravity and Pi behind the existing Agent Provider boundary. Personal
Agent definitions, immutable Provider binding, fixed Sessions, model selection,
Workspace documents and Library continue to use the management and execution APIs
already delivered on main. This requirement adds executable Providers, not another
Agent product, definition store or execution framework. Accounts are pre-authenticated.

## Ownership

```mermaid
flowchart LR
    Client[Existing clients] --> Server[Server: authorization and Worker routing]
    Server --> API[Worker Agent API]
    API --> Router[AgentRouter]
    Router --> Harness[AgentHarness]
    Harness --> Provider[AgentProvider]
    Provider --> Kernel[Built-in Kernel]
    Provider --> ACP[Shared ACP Provider]
    ACP --> SDK[ACP V2 Rust SDK]
    SDK --> Vendors[Codex / Antigravity / Pi]
```

| Owner | Responsibility |
| --- | --- |
| Server | Management metadata, ownership, names, coordination and routing to the owning Worker |
| Worker Manager | AgentDefinitions, configuration and Workspace management; construct and publish instances |
| AgentRouter | The existing single Agent ID to execution-instance index |
| AgentHarness | Admission, trusted context, input, cancellation, lifecycle and canonical persistence/replay |
| AgentProvider / AgentSession | Concrete execution and native Session, configuration and resource differences |
| Shared ACP Provider | Map Talos operations and facts to/from the SDK; retain private native bindings |
| Vendor Provider | Launch configuration and demonstrated vendor-specific differences |
| ACP SDK | Protocol negotiation, supported compatibility behavior, wire transport and process communication |

RPC and library ingress share the Worker business implementation. Server does not
call vendor processes or own native Sessions. Worker operations do not reach into
Kernel objects. Existing Kernel LLM selection and validation remain intact.

## SDK integration

Use the maintained ACP Rust library through its V2 API. Pin a compatible SDK/schema
and required SDK features together when implementation starts. The SDK version and
peer wire version are not Talos product concepts.

Do not build a second protocol layer, handwrite version negotiation, or add a Talos
V1 fallback adapter. Consume the SDK's supported connection and Session behavior.
If it cannot establish a usable connection or perform an operation, propagate the
SDK result through the existing typed error contract. Do not infer integration
success or failure solely from a command name or an advertised version number.

The three presets share one SDK-backed implementation. Vendor-specific code is
limited to actual launch/setup or capability differences. Do not restore earlier
wide protocol expansions before a concrete production caller needs them.

## Execution and lifecycle

Worker assembles the definition's Provider once at creation/update. Running a Turn
looks up the assembled instance; it does not reread YAML or select another Provider.
Harness supplies the existing trusted context, initial input, event sink and scoped
control to AgentSession. Provider acquires or resumes its native Session through
the SDK and maps observed output and outcomes back to Harness.

An Agent definition is a persistent route, not a permanently running process.
Provider owns process/connection lifetime and may share a connection across native
Sessions where supported. Reuse existing task and Session ownership. Closing one
Session must not terminate another. Foreground completion does not imply background
completion. Use the SDK's acknowledgement/completion semantics and cancellation
mechanisms; do not introduce a competing execution state machine or process manager.

## Workspace and persistence

The existing Worker path owner supplies
`$TALOS_HOME/workspace-talos/<userId>/agents/<agentId>/` and a separate optional
project cwd. Do not introduce a vendor-specific Agent workspace hierarchy.

Reuse the existing document reader, context loader, Memory and resource owners.
IDENTITY.md is the editable Agent identity; MEMORY.md remains Talos-owned Memory.
Map the trusted context through supported SDK inputs. Do not copy identities into
another definition field or mirror vendor configuration into Talos-owned documents.

Observed execution content, approvals, usage, outcomes and registered artifacts go
through Harness into the existing Worker journal/projections. Ordinary history and
Library read those records. Native IDs/bindings are private, durable recovery data;
they do not replace Talos Agent, Session or Turn IDs. A failed resume is explicit and
must not silently start a replacement Session. Native history is an explicit
Provider capability, not automatic import with fabricated Talos provenance.

## Capability coverage

Map each existing upper-level operation through its current owning API. Add a
small typed extension only together with a real caller; reuse existing domain
objects across layers. Do not add independent native RPCs, opaque JSON selectors,
JSON-encoded model IDs, or unused capability interfaces.

| Area | Required mapping |
| --- | --- |
| Model and configuration | One client selection interaction; native discovery/applied values are normalized inside Provider |
| Session lifecycle | Create, resume, close, clear and Fork with the supported SDK semantics and existing Talos ownership |
| History and artifacts | Canonical Talos history, explicit native history, authorized resource registration and shared Library |
| Inputs and output | Supported rich input/output, ordered updates and authoritative replacements without stale content |
| Approval and input | Existing structured interaction IDs, choices, input and cancellation |
| Work and terminals | Observed status/output, background lifetime and precise item cancellation when supported |
| Usage and account data | Preserve reported facts and provenance; distinguish unknown from unsupported |
| Auxiliary operations | Audit title generation, compaction, Dream/Memory and other Kernel-facing operations individually |

The implementation inventory records supported, unsupported and not-yet-verified
operations separately for each Provider. Missing functionality returns the existing
explicit typed unsupported result. Do not substitute Kernel execution or infer
account health, subscription balance, model access or quota from unrelated data.
Account information is exposed only through supported SDK/peer data. Login automation
is excluded. Model discovery must not secretly start a conversation or send a prompt.

## Delivery and acceptance

1. Reconcile the current SPI and capability inventory against main and the maintained
   SDK. Treat historical adapters/prototypes as source references, not delivered code.
2. Integrate the shared SDK connection and Provider/Session path. Verify one complete
   production Worker/Harness Turn using a simulated process and existing persistence.
3. Add the three launch profiles and remaining management/interaction mappings through
   their owning APIs. Leave no required operation silently omitted.
4. Verify independent Sessions, restart/resume, background work, precise cancellation,
   approvals, terminal/resource updates and cleanup with simulated processes.
5. In the separately approved vendor integration phase, verify each configured entry
   with minimal prompts and low-cost models. Report actual SDK/peer limitations.

Keep verification deterministic and focused on observable behavior. Preserve Kernel
and Personal Agent regressions. Do not test obsolete wrappers or add exhaustive
field-copy/rename tests. No vendor launch, model call or implementation change is
part of the current planning-only work.
