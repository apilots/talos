# Talos Mobile clients

**feat-073 · Draft** · [Registry](../REGISTRY.md) · Gateway baseline `335b35578`

## Decision

Deliver a native iPhone companion first. Establish Android and HarmonyOS
as peers under [mobile](../../mobile/README.md). Share protocol cases,
state transitions and acceptance criteria. Let each platform own its UI,
lifecycle and credential integration. This preserves platform controls
and leaves room to evaluate shared code after measuring duplication.

Use a typed remote SDK on each platform, following the
[SDK-first architecture](../../docs/architecture/CLIENT_ARCHITECTURE.md).
Keep the [Swift SDK](../../sdk/swift/README.md) independent of the app. Future language SDKs consume the same [Gateway contracts](../../sdk/README.md). Extend SDK coverage by feature and make remaining parity
gaps explicit. No WebView product shell, separate proxy, phone execution
runtime, Desktop IPC or Computer registration credential is needed.

```text
Native views → feature state → account and Computer repositories
                                     ↓
                            typed remote SDK
                                     ↓ HTTPS, multipart, SSE
                          connections.talos.love
                                     ↓ existing Relay
                       owning Computer → Session → Turn
```

A resource handle carries its owner. A scope change invalidates old
callbacks. The draft, admission record, transcript cursor and outstanding
approval have different lifetimes. The [client contract](../../mobile/contracts/README.md)
defines how they are reconciled. [Mobile standards](../../mobile/STANDARD.md)
own the screen-level behavior. The [V8 prototype](../../docs/prototypes/talos-mobile/index.html)
is a local visual reference, with independent example phones.

## Delivery gates

| Gate | Scope and acceptance evidence |
| --- | --- |
| 0 · Contract | Resolve the mobile login kind, verify one authenticated directory read and Computer-scoped request through Connections. Validate the SDK's encoded values against the shared cases and a running Gateway, including approval and queued-message inputs. |
| 1 · iPhone vertical slice | Sign in, select a Computer, resume an ordinary Session and send a Project Turn with an explicit Provider. Interrupt connectivity after admission, resume after backgrounding and prove one durable Turn. Verify no cross-account state after logout. M01–M05, M08, M16–M18. |
| 2 · Conversation control | Add files, model/effort, access, queue and steering, approval/question, stop and read-only child execution. Cross-check with Web on the same Computer, including stale action and concurrent stop. M06–M10. |
| 3 · Tools and settings | Projects, files, plugin controls, memory, automation, profile and preference scope. Test limited rights, missing usage data and device loss during writes. M12–M15. |
| 4 · Agents | Enable personal Agent defaults and bound conversations. Enable Team membership, leader and delivery anchors only against the merged Team contract. Test two recipients and two deliveries to one recipient. M11, M18–M19. |
| 5 · Platform parity | Run the same contract cases and relevant M01–M19 flows on Android and HarmonyOS before claiming parity. Include a physical-device resume test and accessibility evidence for each. |

## Integration questions and release boundaries

| Finding at the pinned baseline | Resolution and owner |
| --- | --- |
| [Cloud login](../../talos-rs/crates/infra/auth/src/cloud.rs) accepts `web`, `desktop`, `tui` and `cli`. | Cloud and Gateway owners must agree on a supported mobile value and verify routing, expiry and logout. Prefer a shared mobile kind with a distinct client name per OS. No unrecognized value or silent impersonation. The iPhone implementation uses the browser flow with an explicit Talos iOS name and the existing web kind. Tests use synthetic grants. Live acceptance and owner confirmation remain open before distribution. |
| Tagged Turn inputs must preserve the pending action or queued message ID. | The shared schema and SDK cases cover both variants. Verify [the inputs](../../mobile/contracts/README.md#tagged-turn-inputs) through Connections before release. |
| Main has personal Agent records. The parallel Team editor at `codex/agent-work-295:e90739ba0` adds `teamId`. | Bind to the merged definitions and authorized exchange identifiers. A selected Team must never silently become an unassigned Agent. No guessed membership, fabricated receipts or access to arbitrary Sessions. |
| `profile/read` exposes daily usage and a separate model summary. | Keep aggregate model totals labelled independently until the service provides matching period-specific rows. |
| Mobile notification registration and delivery are outside this Gateway baseline. | Refresh on foreground. Add push only after a separate delivery, opt-in, revocation and deep-link contract exists. No credentials or task content in push. |

This design introduces no backend API, release identifier, account privilege
or production rollout. Review each gate with the [iOS owner guide](../../mobile/ios/README.md)
and the existing [verification workflow](../../docs/development/DEVELOPMENT.md).
