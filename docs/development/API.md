# Public API conventions

Use typed domain objects with reachable management paths. Keep shared fields on
the owning object and variant fields on typed variants. Mark experimental
surface in the schema and verify it at runtime.

## App Server and JSON-RPC

- Extend the current major protocol. Use singular `<resource>/<method>` names.
  Keep wire names and tags in camelCase. Configuration APIs may mirror documented
  snake_case configuration keys.
- Name types for their owner. Service, Gateway and SDK use `Request`/`Response`.
  JSON-RPC uses `Params`/`Response`/`Notification`. Execution SPI uses
  `Params`/`Result`. Share one definition for each semantic object.
- Use string IDs at the boundary and integer Unix-second timestamps. Rust
  timestamp fields use the `*_at` suffix.
- Preserve the distinction between omitted, null and empty values. Current
  optional payload fields serialize as null when unset. An empty request may
  use `Option<()>`. For request flags that default to false, use a bool with a
  serde default and omit false if appropriate.
- Use cursor pagination for new list methods. Inputs are `cursor` and `limit`.
  Outputs are `data` and `nextCursor` on the wire.

The [schema fixture tests](../../talos-rs/crates/gateway/app-protocol/src/schema_tests.rs)
check generated JSON Schema and TypeScript against Rust. Run the
[owning generators](DEVELOPMENT.md#generated-artifacts) after changing a wire type.

## Worker registration

Registration uses the `NodeType` enum in `params.type`. A personal Talos Computer
uses `NODE_TYPE_PERSONAL` and a Worker managed by Talos Server uses
`NODE_TYPE_MANAGED`. The declaration stays fixed across re-registration.
Node mode still describes attachment as `embedded` or `remote`. Upgrade the
Server and its Workers together. Registration messages are exchanged over gRPC.
Database migrations handle persisted state during upgrade.

## Model reasoning effort

Upgrade clients and Workers together before selecting Max. Provider aliases
reuse the advertised reasoning option.

## Compatibility review

Review affected callers and replay paths for changes to fields, defaults, errors,
ordering and state transitions. Test the value across each changed boundary.
For errors, see [Error handling](DEVELOPMENT.md#error-handling).

## Execution capture capacity

Upgrade Workers and execution-history consumers together before transferring
captures above the former 256 KiB boundary.
