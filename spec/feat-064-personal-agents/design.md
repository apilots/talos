# Personal Agents management with Agent Kernel

Status: implementation in progress. Requirement 1 is independently deliverable.

## Outcome and scope

Users create and manage persistent Personal Agents across authorized Computers,
then chat and inspect their history and outputs using Agent Kernel. Agents is a
global destination: All Computers is the default filter. Computer navigation,
topology and the existing Talos navigation retain their established locations.
Personal Agent conversations reuse the existing Talos composer, bound to the bot
route. They expose neither an Agent Provider nor a Personal Agent picker. The
original Talos home may choose an available Agent Provider before Session creation;
an established Session cannot change its Provider or select a Personal Agent. The
existing LLM Provider · Model control retains its independent behavior. Creation
selects a Computer and Agent Provider. Each bot has one fixed conversationSessionId,
generated and persisted by its Worker at creation. Opening or refreshing a bot
reuses that Session. Bots do not bind projects or expose project controls. Ordinary
Talos project conversations retain their existing behavior.

This design covers definition management, lightweight presentation metadata,
workspace binding and existing conversation features. ACP implementation,
provider-specific controls, login and new Kernel execution capabilities are outside
this requirement. It does not require ACP binaries or an ACP protocol migration.

Worker module ownership and the single execution Harness follow
[Worker business modules](../refactor-049-worker-business-modules/design.md).

## Layers and modules

| Module / layer | Owns | Standard boundary |
| --- | --- | --- |
| Product UI | Agent list, editor, avatar, conversation and details | Existing typed management and Session SDK |
| Management application service | Authorization, global catalog, presentation metadata, coordinating definition changes | Agent management operations |
| Server routing / coordination | Authorized Worker discovery, registration and request/event forwarding | Existing Worker transport |
| Worker definition service | Definition validation, YAML persistence, revisions, executable routes and workspace binding | Worker Agent management API |
| Worker Harness | Session admission, scheduling, controls and canonical execution observations | Existing Session / execution API |
| Agent Provider | Translate stable execution context and controls to the implementation | Existing Provider SPI |
| Agent Kernel | Built-in execution | Kernel's internal API |

The management service composes product policy; it does not execute Agents.
Worker APIs are available independently of the management UI. Embedded clients
use the same logical contracts through existing local transport composition.
Lower layers receive stable typed inputs, not Server services or UI state.
Agent Provider is the sole execution adaptation boundary; Kernel internals do
not enter public product contracts.

## Identity and storage

| Data | Authority | Persistence |
| --- | --- | --- |
| Agent ID, name, Kernel execution settings | Worker configuration owner | Worker YAML `agent.agents[]` |
| Identity Markdown | Existing Worker Workspace document owner | Effective workspace `IDENTITY.md` |
| Avatar, initial model preference, management revision and timestamps | Product management owner | SQLite `agents`, keyed by user, Computer and Agent |
| Worker assignment and definition summaries | Worker facts, projected once per Computer and Agent | SQLite `agent_definition_observations` through Worker inventory synchronization |
| Execution status, Sessions, history, approvals and output references | Worker execution owners | Existing canonical Talos storage |

The Server checks names across Computers with the same owner. An ownerless
embedded Computer has its own namespace. A managed Agent retains its name while
offline. Name checks use the authorized target's ownership and the local
directory, including pending writes. A conflicting claim never contacts another
Computer. If a remote write has an unknown outcome, a snapshot from the same
registration can confirm the name. A new registration's inventory can release
an abandoned claim after the previous connection drains. Execution uses the
immutable Agent reference.

The Server serializes management writes and inventory publication per Computer.
AgentDefinitions serializes local reads and changes with the Worker publication
lock. The transport multiplexes calls independently of the definition API.

Agent ID is generated once on creation. AgentRef contains Computer ID and Agent
ID and is checked against the authenticated caller. Name has one writable source
in YAML. Product records do not contain a second editable execution definition.
Definition observations are keyed by Computer and Agent, not copied per login.
Metadata remains keyed by user, Computer and Agent. Catalog authorization is applied
before pagination through the existing Computer/configuration access owner; metadata
existence does not grant access. Shared Server embedded bots require existing admin
configuration access for listing, reading, mutation and initial execution selection.
The default Talos route remains outside the Personal Agent catalog. Observed facts
retain their freshness; offline means unavailable now, not deleted.

The ordinary system route inherits its name and Kernel defaults from `agent.name`
and `agent.kernel`. Creating a Personal Agent persists only its own definition.
An explicit static list keeps its configured routes. A Personal Agent binds its
Provider at creation. Omitted Provider configuration selects the built-in Kernel
and inherits the Worker settings. An explicit Kernel configuration retains its
own settings. Activity cancellation targets the Session and Turn shown in the row.

New Agent private roots are
`$TALOS_HOME/workspace-talos/<userId>/agents/<agentId>/`.
They contain IDENTITY.md, SOUL.md, USER.md, memory and Session data using existing owners and
lazy initialization conventions. Identity is created and edited through the existing Workspace Docs API,
with an optional agentId resolved to an effective Workspace by the Worker. Ordinary user
and Agent documents share the same reader, writer, optimistic file version and prompt loader.
There is no YAML instructions field or separate Kernel instruction injection.
Agent details offer a read-only MEMORY.md Markdown preview; no editing or save control is shown.
Document previews hide frontmatter and HTML comments without rewriting the source file.
Identity editing previews the current draft through the shared document editor controls;
display titles omit the filename extension. The bot conversation executes in its private Agent
workspace without a project binding. Configuration/path owners derive the binding;
Harness passes it through Provider to Kernel. Ordinary Talos conversations still
keep their user-selected project cwd separate from their user workspace.

## Public operations and communication

Use existing typed domain DTOs, SDKs, pagination, revisions, errors and event paths.
Operation names below describe API responsibilities, not new parallel transports.

| Caller → owner | Operations | Contract |
| --- | --- | --- |
| UI → management | List, read, create, update, copy, delete; avatar update | Authorized AgentRef, typed fields, cursor results and explicit outcome |
| Management → Worker | List/read/create/update/delete definitions | Stable ID, expected revision and typed execution definition |
| UI → existing Session service → Worker | Open/resume Session, send, approve, cancel, read history/outputs | Exact Agent target; existing canonical Session contract |
| Worker → management | Definition and reachability observations | Existing registration/change notifications; read-model projection |

Copy composes read and create in the management service: a new ID and workspace,
without copying Sessions or live execution. No distinct Worker copy engine is
needed. An offline source can be displayed from observations; authoritative read
or mutation requiring its Worker reports unavailable rather than guessing.

The Worker commits the definition to YAML and returns its identity and revision.
The edit preserves the surrounding configuration and comments. The definition
revision is an opaque token derived from the effective definition content. Its
value survives a restart, and clients compare it for equality. Agent names,
descriptions are literal text; identity content is a literal Workspace document. Environment interpolation
remains available in executable configuration such as explicit Provider settings.
The management service writes that single observation and the caller's metadata in
one local transaction. Other Agents on the Computer keep their current entries.
Full snapshots and individual writes share the Computer's inventory owner.
Before forwarding an edit, the Server checks the expected metadata revision under
the target Computer's guard. A stale edit returns Conflict without modifying Worker
YAML. If the Worker has committed and saving metadata fails, retrying the same
request uses the same Agent ID. A caller can read the current record after a lost
reply. Create, update and delete failures use the ordinary API error response.

The global list reads the management projection with Store filtering and cursor
pagination. Reachability is overlaid from the existing authorized directory.
Reads do not contact every Worker, write observations or perform per-item fallback
RPCs. Registration/reconnection and definition changes refresh projections through
the existing synchronization owner. UI invalidates on relevant events and ordinary
refresh/reconnect; it does not depend on unconditional five-second polling.

## Execution, lifecycle and failure boundaries

A Computer registers one Worker connection. The Server authorizes the caller
and selects that connection using the Agent's Computer or the existing Session
binding. It forwards the target Agent ID on the request. The Worker resolves the
current local definition and invokes its bound Provider. Progress and completion
return through the existing execution event and Session subscription paths.

The management directory supplies Agent references to the UI. Its refresh does
not publish an executable handle or reconnect a Worker. An explicit request can
reach its Worker while directory synchronization is pending. Existing automatic
placement for unbound chats can use deployment hints to choose a Computer.

Definition state has one Worker authority; notifications signal changes without
becoming the source for routing. Existing configuration concurrency controls own
updates. Session admission binds an immutable Agent identity and effective context;
editing a definition does not silently retarget an admitted Session. Deletion uses
existing active-execution conflict semantics, removes future admission and retains
canonical historical records. Deletion is not workspace or history erasure.

Existing Kernel model selection and receipts remain authoritative. This feature
does not replace ModelRef with serialized JSON identifiers, generic selector arrays,
or a new compatibility codec. Existing Kernel title and memory behavior stays with
its current owner. Empty identity content is allowed. Definition revisions cover YAML; document versions
cover IDENTITY.md independently, using the existing Workspace document contract.

Errors use TalosError / ApiError with typed codes for authorization, unavailable
Worker, revision conflict, missing definition and incomplete coordinated writes.
The responsible owner reports a failure once. A failed authoritative read is not
hidden by stale writable data, an alternate route or a fabricated default.

## Acceptance boundary

Without ACP installed, an authorized user can create, edit, copy and delete a
Kernel Agent, select it, converse, reconnect and read its history and outputs.
All/filter behavior, offline state, revision conflicts and retry outcomes are clear.
Bot conversations retain their one persisted Session and private Agent workspace;
ordinary Talos project behavior, permissions and Session isolation hold. Existing Talos chat, model selection and stored receipts continue to work.
Relevant browser and owning backend scenarios cover these behaviors without
asserting internal locking, polling or publication implementation details.

## Library scope

Talo and Personal Agents share one Library concept and the existing FileService
query and preview components. Both input attachments and execution-produced files
are included. Both surfaces use the existing files API with an optional typed Session filter.
The File Store resolves canonical Session file references before pagination;
unrelated Computer files are excluded. No separate Library protocol or store is
introduced. Session reads continue to use their existing local/Server owner.

### Initial model preference

The product-owned Agent metadata stores an optional existing `ModelSelection`. The creation form reads the selected Worker's real model catalog through the existing model API and saves this preference with the Agent's avatar. The bot's first conversation composer uses that selection; after admission, the existing Session model selection is authoritative and remains editable for subsequent Turns. Agent Provider remains immutable and is independent of this LLM Provider and Model control. Planned ACP Providers may appear as disabled UI options; they are not executable capabilities.

## Directory activity

The directory orders Agents by the requesting user's fixed Session activity time
before pagination. It uses definition creation time for a bot without a Session.
The sidebar shows the Computer name and activity time. Definition reads and saves
return no activity projection. The Kernel is built in, so the editor can offer it
on any available Computer. Planned ACP options remain disabled.

Definition management and workspace previews depend on Computer reachability, not Agent
execution availability. A disabled Agent remains editable, duplicable and deletable while
its Computer is online.
