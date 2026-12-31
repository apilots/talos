# Remote SDK parity

Run `just gen-app-protocol` from the repository root to regenerate the contract
and bindings. Run `python3 -B sdk/contracts/check_parity.py check-regen` on a
clean checkout to verify deterministic output. The SDK parity workflow builds
the four public adapters and runs them against the same local HTTP/SSE fixture.

## SDK contract

The Rust manifest owns operation IDs, profile requirements and HTTP metadata.
Swift and Kotlin consume the same inventory, schema and enum spellings. TypeScript
uses the Rust exporter. The HTTP table is a generated projection. Use the
generated APIs for ordinary calls and dedicated adapters for streams, uploads,
media and browser redirects.

- Account routes carry scope `root`. Even from a selected Computer they omit
  the Computer header. Browser login start, status and cancellation also
  omit the account credential. Use Rust `GatewayLoginClient`, TypeScript
  `auth.login`, Swift `loginAPI` or Kotlin `TalosClient` to sign in from a
  fresh client. Computer-scoped operations retain their target.
- After account verification only GET is eligible for automatic 401 recovery.
  Reconcile an uncertain admission with its original request ID before retrying.
- The directory scenario exercises account login and the Computer lifecycle
  with synthetic records. Project admission and reconciliation share one
  project, model, permission, attachment and request ID across all clients.
- The preview scenario compares bytes from a 206 Range request and an offset
  read, then cancels a second transfer and observes the lease closing.

## Reading the aggregate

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
  In particular, the native configuration deletion tests verify request shape
  and response decoding. The current configuration service rejects deletion.

## Extending coverage

For a new or changed required remote route, implement the public call in each
SDK. The mandatory `positive-operations` scenario selects all requirements
outside explicit `positiveOperations` lists. `positive.py` derives requests
and responses from the wire schema. Run `python3 sdk/contracts/generate_native_probes.py`
to refresh typed Swift and Kotlin calls. Rust expands the protocol manifest
and TypeScript resolves the public client groups at runtime.

The runner sends only parameters to adapters. Each adapter calls the public
SDK and returns decoded values. The loopback fixture checks the actual route,
target, credentials, payload and results. An RPC dispatch also exercises
`transfer/appRequest`. The OAuth callback is a URL construction check.
New transports need explicit probes. Keep ordering, streaming and stateful
checks in named scenarios. Retain platform tests for distinct local behavior.

Pull requests compare the aggregate with the target commit via `--base-rev`.
Once the base has a contract, removing or downgrading a required operation,
losing an existing operation/scenario pair, or adding or changing a required
inventory entry without shared evidence fails the check. A protocol change
that retires a requirement must explicitly revise the policy in review.
The RPC wire digest includes all reachable request and response definitions,
including nested fields and enum spelling overrides. Documentation edits are
ignored. A changed digest needs positive operation evidence. Reviewers must
also check assertions for the changed fields in existing scenarios.
The digest ties reports to the schema and revision but cannot infer semantic
changes or prove untested methods work.
