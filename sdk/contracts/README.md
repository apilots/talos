# Remote SDK parity

Run `just gen-app-protocol` from the repository root to regenerate the contract
and bindings. Run `python3 -B sdk/contracts/check_parity.py check-regen` on a
clean checkout to verify deterministic output. The SDK parity workflow builds
the four public adapters and runs them against the same local HTTP/SSE fixture.

## Reading the aggregate

- `remoteRequirements` describes the required wire operations, their binding
  sources, transports and RPC type names. The inventory classifies API intent.
  A generated route alone cannot establish public callability.
- Each remote target records `positiveOperations` by operation, scenario and
  observed transport. A passing case must make the corresponding successful
  request. For the shared RPC endpoint the method in the body must match.
  The scenario evaluator checks the operation-specific results and ordering.
- `unverifiedRequiredOperations` lists every remaining requirement for that
  target. An operation may have language-specific tests or an implementation
  and still lack shared behavioral evidence. These entries stay visible even
  on a successful developer check. This report cannot certify full parity.
- The adapter suite exercises synthetic loopback credentials and server data.
  In particular, the native configuration deletion tests verify request shape
  and response decoding. The current configuration service rejects deletion.

## Extending coverage

For a new or changed required remote route, implement the public call in each
SDK and exercise it in a mandatory remote scenario in `behavior.json`. List
successful wire operation IDs in `positiveOperations`, check the expected
result in the evaluator and update the four adapters and fixture. Include
any special transport handling, for example a WebSocket handshake, in the
fixture before claiming coverage.

Pull requests compare the aggregate with the target commit via `--base-rev`.
Once the base has a contract, removing or downgrading a required operation,
losing an existing operation/scenario pair, or adding or changing a required
inventory entry without shared evidence fails the check. A protocol change
that retires a requirement must explicitly revise the policy in review.
Changes inside an existing payload type still need scenario assertions.
The digest ties reports to the schema and revision but cannot infer semantic
changes or prove untested methods work.
