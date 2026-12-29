# Talos for Android

Native Kotlin and Jetpack Compose client for Android 8.0+ (API 26).
The app ID is `love.talos.android`. Version 0.0.1 targets API 35.

## Build and run

Install JDK 17 and the Android SDK (platform 35, build tools 35.0.0 and
platform tools). Point `ANDROID_HOME` or the ignored `local.properties`
at the SDK. The Gradle 8.11.1 wrapper also runs on JDK 21 with a local
JDK 17 toolchain. From this directory, run

```sh
./gradlew :app:assembleDebug
./gradlew test lint
# Start an emulator or connect a development device before these steps.
adb devices
./gradlew connectedCheck
./gradlew :app:installDebug
```

The debug APK is under `app/build/outputs/apk/debug/`. Use an emulator
with a browser for interactive Talos Cloud sign-in. Never package credentials
or device approval codes. Use an isolated test Computer for live turns.
Keep screenshots and local test scripts under the repository's `output/`.

## Scope and ownership

- `:app` wires the lifecycle and account, workspace and conversation state.
  A verified account selects an online Computer via Connections. Returning
  from the background checks access and reloads server state. A cold start
  verifies the saved credential and returns to Computer selection.
- `:feature:account` owns login, device authorization, directory and offline
  guidance. `:feature:home` shows ordinary sessions with pagination and
  title search over loaded pages. `:feature:sessions` shows text history,
  streaming updates, follow-ups and stop. System Back closes the current view.
- `:core:designsystem` shares colors, provider artwork and avatars. English
  and Simplified Chinese resources follow Android locale and light/dark mode.
- `:core:storage` protects the credential, scoped drafts and pending sends
  with Android Keystore. Logout clears local data. Do not put prompts,
  credentials or approvals in saved UI state.
- The standalone [Kotlin SDK](../../sdk/kotlin/README.md) owns HTTP, Relay,
  Gateway, SSE and wire projections. The app persists a request identity
  before sending and never automatically resubmits an uncertain admission.

This first slice uses the server's model and permission defaults. It shows
the last 20 completed turns and the active turn. Project and team sessions,
attachments, detailed tool timelines, approval controls and automation are
outside this slice. Continue a turn waiting for approval on the computer.

See the [mobile standard](../STANDARD.md), [client contract](../contracts/README.md)
and [delivery gates](../../spec/feat-072-talos-mobile/design.md).
