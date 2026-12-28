# Talos SDKs

Applications use a language SDK to access the Gateway. The Gateway owns product
semantics. Connections authenticates a remote caller and routes requests to
the owning Computer over its outbound Relay connection. Root operations such
as account verification and Computer discovery stay at Connections.

| Implementation | Source | Client path |
| --- | --- | --- |
| Rust | [Gateway SDK](../talos-rs/crates/gateway/sdk) | App Server and Gateway clients |
| TypeScript | [SDK packages](../talos-app/ts-sdk/packages) | Web and Desktop adapters |
| Swift | [Swift package](swift/README.md) | HTTPS, SSE, WSS and App Server JSON-RPC |

## Adding another language

1. Read the [client architecture](../docs/architecture/CLIENT_ARCHITECTURE.md).
   Keep the language package independent of the consuming application's
   navigation, UI, credentials store and draft persistence. Future Kotlin
   consumers should use a separate SDK just as iOS uses Swift.
2. Use [Gateway methods](../talos-rs/crates/gateway/app-protocol/src/manifest.rs),
   [wire types](../talos-rs/crates/gateway/app-protocol/schemas/app-protocol.schema.json)
   and the [HTTP table](contracts/gateway-http.json). Every HTTP row
   carries the RPC method, verb, path template, parameter encoding and node
   parameter scope. `none` scope still allows a Computer-bound transport.
   HTTP metadata alone does not specify special transports such as Turn
   admission, login, streaming and file transfer.
3. Match observable behavior across SDKs. Preserve field casing, omission vs
   null, ordered content, owner checks, cursors, error codes, idempotency and
   terminal outcomes. Distinguish acceptance from execution and an uncertain
   write from failure. Use the [shared cases](contracts/cases.json) and add
   negative and recovery tests to each language adapter. Keep server-owned
   command parsing and scheduling on the Gateway.
4. After `just gen-app-protocol`, sync the HTTP table with the generated
   TypeScript routes. Check [enum field names](contracts/enum-fields.json)
   against serde when variant fields change. Regenerate Swift bindings with
   `python3 sdk/swift/scripts/generate_routes.py`.
   Run `just test -p talos-app-protocol` and `python3.12 sdk/contracts/validate.py --typescript`
   with jsonschema 4.x. The Rust fixture tests protect generated outputs.
   The Python check compares the HTTP table and RPC signatures with
   TypeScript and validates the examples against the Gateway schema. The
   TypeScript flag also compiles the examples with the SDK's own compiler.
   Swift round-trips the full JSON values of the shared cases.
   Run each SDK's tests as well. Matching routes alone cannot establish
   runtime parity.

The [method matrix](swift/METHODS.md) lists the Rust manifest and TypeScript
wire names, Swift entry points, input and result types and transport support.
See the [Swift usage guide](swift/README.md) for streaming and binary adapters.
