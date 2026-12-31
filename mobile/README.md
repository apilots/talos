# Talos Mobile

Mobile clients control work on a signed-in user's Computers through
`https://connections.talos.love`. A Computer owns each Session and executes
Turns. A phone can observe a run, send input and resolve an approval without
becoming an execution host.

**Status** · V8 is the interaction baseline. The first [iPhone implementation](ios/README.md)
covers browser login, Connections, Computer selection, ordinary and Project
Sessions, execution inspection, approvals, Project management and Goal/Loop controls. Android and HarmonyOS have platform guides. See the delivery gates
for pending features and live acceptance requirements.

## Start here

| Need | Read |
| --- | --- |
| Product behavior and review scenarios | [Mobile standard](STANDARD.md) and [interactive prototype](../docs/prototypes/talos-mobile/index.html) |
| Routing, authorization, commands, streaming and recovery | [Client contract](contracts/README.md) |
| Shared examples for SDK tests | [Wire cases](../sdk/contracts/cases.json) |
| First delivery and architecture decisions | [feat-075](../spec/feat-075-talos-mobile/design.md) |
| iOS architecture and dependencies | [Module guide](ios/ARCHITECTURE.md) |
| Platform conventions | [iOS](ios/README.md) · [Android](android/README.md) · [HarmonyOS](harmony/README.md) |

Open the prototype locally. The desktop opens on `#provider` and phones start
at sign-in. Use `#agent` to inspect Agent creation, `#home` for
a returning user and `#composer` for attachment and model selection. In the
scenario selector, open 权限模式 to inspect the access warning. The sample
phones are independent and never connect to a Computer.

## Ownership

- `mobile/` owns shared mobile behavior, standards and acceptance cases.
- [Shared SDK contracts](../sdk/README.md) own the synthetic examples. The Gateway owns the
  [schema](../talos-rs/crates/gateway/app-protocol/schemas/app-protocol.schema.json)
  and [method manifest](../talos-rs/crates/gateway/app-protocol/src/manifest.rs).
  Reference them directly. Do not fork the protocol for each platform.
- `mobile/ios/`, `mobile/android/` and `mobile/harmony/` own platform projects,
  native presentation, storage and platform tests. Use the independent
  [Swift SDK](../sdk/swift/README.md) on iOS and the
  [Kotlin SDK](../sdk/kotlin/README.md) on Android.
  Use **Talos** for the visible app name on all platforms.
- The [Web SDK](../sdk/typescript/packages/core/src/client.ts) and
  [Web chat](../talos-app/web/src/features/chat) provide parity references.
  Resolve contract gaps with their owners before enabling the affected feature.

## Change workflow

1. Read the [repository rules](../AGENTS.md), [lessons](../LESSONS.md),
   [development guide](../docs/development/DEVELOPMENT.md) and platform README.
2. Identify the actor, owning Computer and resource for every read and write.
   For a cross-platform behavior change, update the shared standard and
   acceptance case in the same change. Record platform exceptions explicitly.
3. Validate the shared cases, run affected platform tests and verify changed
   screens on representative devices. Include the tested OS, appearance,
   network state and remaining gaps in the review. Keep evidence in `output/`.
4. Keep product credentials, signing material, local SDK paths, generated
   build output and personal data out of version control. Publishing,
   merging and deployment require explicit approval.
