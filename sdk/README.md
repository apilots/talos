# Talos SDKs

Talos clients share a Gateway protocol and a remote behavior contract. Each
language keeps its native public API and transport implementation. The
[protocol manifest and schemas](../talos-rs/crates/gateway/app-protocol)
define the wire types. The [inventory](contracts/inventory.json) classifies
each operation by profile, scope and transport.

| SDK | Primary consumers | Workspace |
| --- | --- | --- |
| [Rust](rust) | CLI, TUI, native host and test client | `talos-rs/Cargo.toml` |
| [TypeScript](typescript) | Web and Electron | `talos-app/pnpm-workspace.yaml` |
| [Swift](swift/README.md) | iOS and iPadOS | Swift Package Manager |
| [Kotlin](kotlin/README.md) | Android and JVM | Gradle |

## Five SDK principles

1. The Gateway protocol owns wire semantics. Keep one manifest and schema.
2. Generate typed methods, request and response models, and mechanical bindings.
3. Implement transport, cancellation, retries, cursor recovery and state in each
   native SDK. Keep platform presentation and product policy in the application.
4. Specify observable behavior once as shared positive scenarios. Test adapters
   invoke public SDK methods and record observations only.
5. Require matching scenario coverage and versioned evidence from all four SDKs
   in CI. Update the contract, bindings and implementations together.

## Client ownership

The product selects a connection and identifies the computer that owns a session.
Use the explicit session route before a cached owner or current selection.
Keep queries, cursors and drafts scoped to the account, connection and computer.
Changing the selected computer must never redirect an existing session. Aggregate
views retain the owner of each result. Use the authenticated local alias only
after establishing the local identity. Preserve local access during outages
without assuming an unknown computer is local.

- Account, discovery and login calls use the root client. Computer-scoped calls
  and subscriptions use the bound client. The SDK supplies the target header
  for HTTP and SSE. Credentials and target selection must stay on their own
  connection. Respect the server's capabilities and ownership checks.
- A client can connect to Connections directly or through a configured Server.
  The Server handles local targets locally and can proxy a remote target through
  Connections. Connections authenticates and relays traffic to the owning
  computer. Its Gateway executes the operation. Preserve streaming, cancellation
  and status codes at transparent proxy boundaries.
- Reconcile an uncertain write against its original request ID before retrying.
  Reuse admission IDs only for the same input. Keep internal errors and
  credentials out of product messages. Do not forward preview or desktop
  access tickets to another issuer.

### TypeScript SDK

[Core](typescript/packages/core) owns typed calls, scope and event semantics.
[Browser](typescript/packages/browser) supplies HTTP, SSE and desktop streams.
Use `client.forComputer(id)` for remote product calls. The
[App Server adapter](typescript/packages/app-server) provides JSON-RPC and
Electron main/preload IPC. Desktop uses the bundled app-server for local work
and a scoped cloud client for remote work. Renderer code must not own host
credentials or open arbitrary network connections through the bridge.

### Rust SDK and embedded SDK

`talos_sdk::GatewayClient` defines the capability contract.
`AppServerClient` supports JSON-RPC over stdio and scoped remote HTTP via
`connect_computer_http`. The [embedded adapter](../talos-rs/apps/sdk-embedded)
implements the same contract against an in-process Gateway and can delegate
remote work. It stays with the runtime because the host composes services,
storage and execution. Application hosts own identity and transport selection.

## UI implementation

Use server facts for progress and completion. Keep local pending input visible
until its public message is reconciled. Account changes invalidate subscriptions
and cached state. Resume a running turn from the active snapshot's
`lastEventId` and `lastEventSeq`. The session tail can be newer than the
snapshot. Merge history and stream events by stable identity, preserve offsets
per subscription and recover gaps before advancing the cursor. A closed stream
does not imply completion. Keep foreground turn IDs separate from background
request and delegation IDs. Route late outcomes to their original conversation.
See [runtime ownership](../docs/architecture/RUNTIME_ARCHITECTURE.md) and
[shared outcome examples](contracts/primary-outcomes.json).

## Shared type pipeline

1. Change the owning Gateway protocol definition and its profile classification.
2. Run `just gen-app-protocol` at the repository root. The Rust exporter writes
   schemas and TypeScript bindings. Native generators consume the wire schema,
   inventory and field mappings to produce Swift and Kotlin bindings and probes.
   Keep generated sources in sync with their owners.
3. Implement public calls in each supported SDK. Use the
   [positive contract](#positive-contract) for common behavior and keep
   transport-specific lifecycle and ordering assertions in their owners.
4. Run `python3 -B sdk/contracts/check_parity.py check-regen` from a clean tree
   and the [parity workflow](../.github/workflows/sdk-parity.yml) for the same
   source revision. Compare coverage against the base branch.

The protocol version describes wire compatibility. The contract version
identifies the test format. Package versions follow their release process.
A matching version alone cannot demonstrate equivalent behavior.

## Positive contract

Use generated APIs for ordinary calls and dedicated adapters for streaming,
uploads, media and browser redirects. Sign in with Rust `GatewayLoginClient`,
TypeScript `auth.login`, Swift `loginAPI` or Kotlin `TalosClient`. Browser
login start, status and cancellation omit account credentials. Root calls
omit the computer header even from a bound client. Only GET is eligible for
automatic 401 recovery after verifying account identity.

The parity workflow runs public SDK adapters against a local HTTP/SSE fixture.
The directory scenario covers login and the Computer lifecycle. Admission and
reconciliation reuse the same project, model, permission, attachment and
request ID. Preview compares Range and offset reads and checks cancellation.

- `remoteRequirements` describes the required wire operations, their binding
  sources, transports and RPC type names. The inventory classifies API intent.
  A generated route alone cannot establish public callability.
- Each remote target records `positiveOperations` by operation, scenario and
  observed transport. A passing case must make the corresponding successful
  request. For the shared RPC endpoint the method in the body must match.
  The scenario evaluator checks the operation-specific results and ordering.
- `unverifiedRequiredOperations` lists every remaining requirement for that
  target. Any gap fails aggregation. Coverage establishes a successful path
  per required operation, not every argument variant or backend behavior.
- The adapter suite exercises synthetic loopback credentials and server data.

### Extending coverage

Regeneration replaces generator-owned files, including generated test
drivers. Keep handwritten behavior and scenario definitions in separate
files. A clean regeneration check detects drift, not edits lost by running
the generator locally. The SDK parity workflow checks declared capabilities.
The main branch requires the aggregate check. Unrelated changes skip the
SDK jobs. SDK, protocol, shared build input and workflow changes run all four
targets. Manual dispatch always runs the suite.

For a new or changed required remote route, implement the public call in each
SDK. The mandatory `positive-operations` scenario selects all requirements
outside explicit `positiveOperations` lists. `positive.py` derives requests
and responses from the wire schema. Run `python3 sdk/contracts/generate_native_probes.py`
to refresh typed Swift and Kotlin calls. Rust expands the protocol manifest
and TypeScript resolves the public client groups at runtime.

Add an `examples` map to a remote scenario in `behavior.json` to exercise
specific values through the generated drivers. Each RPC key can supply
complete `params`, a complete `response`, or both. Omitted halves come from
the schema. These cases add evidence alongside the baseline probes. Use
distinct scenario IDs for variants of one RPC. Each call is independent,
so use a dedicated stateful scenario when order matters.

The runner sends only parameters to adapters. Each adapter calls the public
SDK and returns decoded values. The loopback fixture checks the actual route,
target, credentials, payload and results. An RPC dispatch also exercises
`transfer/appRequest`. The OAuth callback is a URL construction check.
New transports need explicit probes. Keep ordering, streaming and stateful
checks in named scenarios. Retain platform tests for distinct local behavior.

### Stateful positive scenarios

[The generator](contracts/stateful.py) expands the `statefulScenarios` manifest
at run time. Define a flow once as ordered RPC triples (operation, input,
expected decoded value). Reuse fields across steps for identities and revisions.
A nested list starts a concurrent wave. The fixture holds responses until all
members arrive. Independent calls have distinct step IDs even for the same
operation. The runner checks requests and decoded snapshots for every step.
Fixture values are fixed before the run and only inputs reach the drivers.

Stream schedules alternate live events with replay pages. The oracle checks the
actual recovery cursors and ordered events. A lost write response permits one
active-turn read. An observed turn is a candidate, never proof of admission.
No adapter may advance a cursor, deduplicate, retry, synthesize a business
result or change an SDK state. Keep native tests for platform-specific behavior.

The aggregate binds the expanded schedules to the bundle digest and checks
ordered wire evidence. These checks cover the declared schedules. Server
persistence, model decisions and application presentation still need integration
tests. Run the commands in [SDK parity CI](../.github/workflows/sdk-parity.yml)
to reproduce the suite.

Pull requests compare the aggregate with the target commit via `--base-rev`.
Once the base has a contract, removing or downgrading a required operation,
losing an existing operation/scenario pair, or adding or changing a required
inventory entry without shared evidence fails the check. A protocol change
that retires a requirement must remove the operation from the inventory
and record its ID and rationale in `retiredOperations` in the same review.
Only newly recorded retirements count against the base revision. Downgrades
and loss of coverage for retained operations still fail the check.
The RPC wire digest includes all reachable request and response definitions,
including nested fields and enum spelling overrides. Documentation edits are
ignored. A changed digest needs positive operation evidence. Reviewers must
also check assertions for the changed fields in existing scenarios.
The digest ties reports to the schema and revision but cannot infer semantic
changes or prove untested methods work.

## Development and new languages

Run Rust checks with `just test -p talos-sdk -p talos-app-protocol`.
Use `pnpm --dir talos-app install --frozen-lockfile` and
`pnpm --dir talos-app check:repo` for the frontend workspace. See the native
package guides for local build requirements.

A new SDK needs a language directory, typed bindings, an explicit capability
profile, an adapter using public APIs, shared positive evidence, deterministic
regeneration and a required target in CI. Mark optional and unsupported
operations explicitly. Test actual platform transports independently where the
loopback fixture cannot establish their behavior.


### Mobile integration

The mobile workflow checks app sources for direct network clients and raw
Gateway methods. Keep transport and wire mapping in the SDK, and presentation
and platform identity in the app. SDK changes select every native app present
in the checkout. iOS runs SwiftPM tests and an iPhone Simulator smoke test.
Android runs build, lint, unit tests and an API 35 instrumentation test that
exercises the Gateway on Android's runtime.
