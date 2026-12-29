# Talos for HarmonyOS

**Design stage.** Proposed native HarmonyOS client named **Talos**, using
ArkTS and ArkUI in a Stage model project rooted here. No application module,
bundle name, signing profile or SDK version is configured yet.

Follow the [mobile standard](../STANDARD.md), [client contract](../contracts/README.md)
and [delivery gates](../../spec/feat-073-talos-mobile/design.md).

## Engineering conventions

- Use the entry UIAbility to wire account scope, lifecycle and navigation.
  Keep ArkUI pages focused on presentation. Isolate typed domain state,
  feature actions and platform adapters from component rebuilds. Consume an
  independent SDK following the [shared contracts](../../sdk/README.md).
- Keep one observer per visible Session. On background, stop observation
  without stopping the Computer's Turn. On foreground, restore the verified
  actor and Computer before reconciling history and pending actions. Restore
  identifiers only from navigation state.
- Open authorization and file selection through system UI. Use a platform
  secure storage adapter for credentials and protected application storage
  for drafts. Keep tokens and message bodies out of ability parameters,
  diagnostic events and backups.
- Verify incremental event delivery with the selected networking API before
  implementing live chat. Test split UTF-8 characters, multiline events,
  cancellation, expired cursors and proxy buffering. A buffered response
  cannot demonstrate live streaming.
- Preserve focus, keyboard insets and text scaling. Back dismisses sheet
  detail before its parent. Provider selection follows the same creation
  rules as iOS and Android.

## Bring-up and review

Record the chosen DevEco Studio, SDK, build tools, module names and test
commands when the project is created. Start with shared contract examples
and local reducer tests. Add device UI automation for M01–M19 as features
land. Exercise ability recreation, foreground recovery, system picker
cancellation, account switching and unavailable Providers on a physical
device. Keep generated output and signing materials outside source control.
