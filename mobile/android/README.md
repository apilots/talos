# Talos for Android

**Design stage.** Proposed native Android app named **Talos** with Kotlin,
Jetpack Compose, coroutines and a Gradle project rooted here. No wrapper,
manifest, application ID, signing configuration or minimum SDK is set yet.

Follow the [mobile standard](../STANDARD.md), [client contract](../contracts/README.md)
and [delivery gates](../../spec/feat-071-talos-mobile/design.md).

## Engineering conventions

- Use `app` for composition and lifecycle, `feature` for screens and
  ViewModels and domain code for state and reducers. Consume an independent
  Kotlin SDK for bindings, HTTP, upload and SSE. Follow the
  [shared SDK contracts](../../sdk/README.md). Keep wire values out
  of Composables. Expose immutable state via StateFlow.
- Bind collection to the visible destination. Cancel observation on background
  and recover from the server on return. Configuration changes must not start
  a second admission or subscription. Persist scoped drafts and pending
  request identities before dispatch. Restore route identifiers only.
- Use the system browser and system file and photo pickers. Protect local
  secrets with a Keystore-backed adapter and exclude sensitive records from
  backup. Keep credentials, prompts and approvals out of Intents and saved UI
  state. Do not depend on a permanent background service for correctness.
- System Back dismisses the innermost sheet before leaving the conversation.
  Handle keyboard insets and large font scales. Preserve TalkBack focus and
  accessible meanings for icon-only actions and read-only Provider values.

## Bring-up and review

When the Android target starts, record the selected toolchain, SDK range,
application ID and Gradle wrapper in this directory. Use the shared wire
examples as local JVM test inputs. Add unit tests for account changes,
timeline recovery and Provider binding. Run Compose tests for M01–M19 as
features land. Exercise rotation, process recreation, permission denial
and network changes on an emulator and a physical device.

After the wrapper and tasks exist, run `./gradlew test lint connectedCheck`
from this directory with a connected test device. Store test evidence under
the repository's `output/`.
