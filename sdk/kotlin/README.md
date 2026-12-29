# Talos Kotlin SDK

The JVM 17 library exposes [Talos and Gateway](src/main/kotlin/love/talos/sdk/Talos.kt).
The [Android build](../../mobile/android) includes this directory as `:sdk`.
The library has no Android framework, storage or UI dependency.

`Talos.production()` uses only `https://connections.talos.love`. Call
`checkService()` for health and Relay discovery. Open the returned
`LoginAttempt.loginUrl` in the system browser, poll according to the
current interval until expiry and verify the authenticated credential
before saving it. A restored credential also needs verification.
A Computer client binds one credential and one node for its lifetime.
Cancel its consumers on account or Computer changes.

## Ordinary text chat

- `recent(cursor)` returns one page of ordinary sessions for this Computer.
  Treat a failed page as unavailable. Keep the previous page and cursor.
- `observe(sessionId)` emits a full snapshot of the latest 20 completed
  turns and the active turn, then updates while running. Each emission
  replaces the previous snapshot. Only user and assistant text is projected.
  On interruption, start a new collection to rebuild from server state.
- Generate and persist the session ID, request ID and exact text before
  `send`. New sessions use the kernel provider with inherited model and
  permission defaults. Continuations omit the provider. A transport error
  leaves admission uncertain. Reconcile against history before attempting
  an explicit retry with identical arguments. Never treat admission as
  completion.
- `stop` targets the exact active turn. A cancelled observation only closes
  the subscription. Check the returned outcome before reporting cleanup.

See the [mobile contract](../../mobile/contracts/README.md) for lifecycle
and identity rules. From `mobile/android`, run `./gradlew :sdk:test` for
JVM tests using local HTTP fixtures and the [shared cases](../contracts/cases.json).
