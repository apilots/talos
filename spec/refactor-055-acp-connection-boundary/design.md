# Keep protocol decisions inside the ACP connection

Draft · [Issue #331](https://github.com/apilots/talos/issues/331) · Follow-up to #330

## Decision

`AgentProvider` and `AgentSession` are the only execution contracts. Harness and its callers consume Talos capabilities, events and results. They must not choose behavior by transport, provider identity or negotiated version. Only construction code needs to know which concrete provider to instantiate. No changes to the Talos contracts or wire format.

`provider-acp` implements those contracts once. Extend its existing `connection::Handle` and `connection::Session` with the few missing operations. Do not implement a second provider trait per version, mirror the SDK schema, or duplicate the Turn loop. Share a request path when behavior matches; isolate only differing SDK calls and completion semantics.

## Boundaries

- **Adapter setup:** keep launch defaults, permission mapping and metadata inspectors in the adapter. Replace public `with_v1_fallback` and `with_v1_concurrent_prompt` with version-free endpoint requirements (allow compatibility negotiation; supports concurrent prompts). Only `connection` interprets them against the negotiated endpoint. Preserve existing opt-ins, including Antigravity; never broaden fallback or enable steering globally. This tightens #331 beyond runtime dispatch alone.
- **Connection:** own negotiation, native requests, routing and response ordering. Move the V1 backend under `connection` alongside V2. Make `Handle.peer`, native variants and raw SDK connection access private; expose an opaque session. Resolve prompt replies, acknowledgements and idle notifications inside `connection`. Turn and Compact consume the same completion outcome (stop reason and usage, or error), not a renamed `Incoming::V1End`. Neither caller counts native replies or reconciles their ordering with idle notifications. Do not export version predicates or equivalent mode flags. Reuse shared SDK value types internally where semantics match.
- **Provider:** own cache policy, projection, Session lifetime and one Turn state machine. Ask for an operation or consume its outcome, never infer a version from capabilities.

## Slash commands are prompt text

Except for explicitly reserved Talos-local commands, pass user input such as `/review args`, `/compact` and unknown `/xxx` unchanged through the ordinary Turn. The selected agent decides whether and how to execute it. `AvailableCommandsUpdate` drives discovery and completion, not authorization or a Turn allowlist. Do not parse arguments, synthesize a second request, or add per-command dispatch in the provider or connection.

Only an explicit Talos compaction operation calls `AgentSession::compact` and requires advertised support. Typing `/compact` does not select that operation. Both entry points use the same prompt transport; the connection never inspects command text.

In a native session, Enter on literal text must not implicitly choose a highlighted completion or consume an unknown command. Retain explicit menu actions and exact Talos-local commands. Use the existing native-session context, never provider names or ACP versions. Preserve non-native command handling.

Acceptance: on both backends, verify that unadvertised commands, arguments (including whitespace) and literal `/compact` reach the peer exactly once as text, with normal Turn results. Contrast this with an unadvertised programmatic compact, which must not send a prompt.

## Migration and acceptance

1. **Account and configuration.** Query account, quota and options through `Handle`. When a temporary session is required, return a probe operation that configuration runs only on cache miss or refresh. Share one config write path: live updates publish at response receipt, not when the waiter resumes; probes consume the result without publishing to a live session. Test refresh, cancellation, late replies and intervening notifications.
2. **Work and close.** Replace `session.rs` calls to `connection.v2()` with work availability and cancellation operations. Preserve unsupported errors. Let connection perform applicable terminal shutdown and report whether close guarantees completion. Without a barrier, retain routing until outstanding prompt results drain. Test both close paths, grace and cancellation.
3. **Turn.** Let submission return accepted or awaiting acknowledgement; reject unsupported input before submission. Keep pending delivery until actual acknowledgement. For concurrent prompts, account for every outstanding request and recheck liveness before and after async input construction. Test last-response races, rejection and exactly-once delivery settlement.
4. **Compact.** Keep `AgentSession::compact` distinct from a chat Turn. When enabled and advertised, submit `/compact` through the same ACP prompt path as Turn, sharing acknowledgement, event routing, cancellation and completion handling. Keep command checks, no-session `NoChanges`, rejection of interactive requests and compaction event/result projection in `session/compact.rs`. Test both supported backends: send exactly once, never send when unadvertised, preserve usage and stop reason, and settle once on success, rejection or cancellation. Verify that early idle cannot mask a failed submission and late replies cannot complete the next operation.
5. **Enforce.** Migrate all adapter constructors and tests, remove versioned public entry points and compile all callers. Verify both backends against the same observable Talos behavior where supported, including fallback-disabled profiles. Rust privacy must prevent business modules from matching native variants or extracting a raw peer. No new upper-layer ACP branch.
