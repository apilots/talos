# TestFlight delivery for Talos iOS

Use the shared Talos scheme and the production app entry point. Run from
`mobile/ios` on macOS with full Xcode installed. Set `DEVELOPER_DIR` if Xcode
is outside /Applications. Keep the adjacent Swift SDK and contracts at the
same revision as the app. Use a reviewed source tree, never a UI test copy.

## Local checks

```sh
./scripts/test.sh
python3 scripts/testflight.py local
```

The local command uses the pinned packages and the generic iOS device destination.
The unsigned Release archive in `build/testflight/local/1/` cannot be uploaded.
The check inspects the actual app bundle, both languages and camera descriptions,
app icon entries, preference privacy declaration, device families and dSYM.
It does not replace Apple's validation or a signed device test.

## One-time setup

- Use an Apple Developer Program team in Xcode Settings → Apple Accounts.
  A free Personal Team can test on a device but cannot distribute TestFlight builds.
  Have the Account Holder accept pending agreements. Use an account authorized for
  automatic signing and distribution on the selected team.
- Confirm the explicit bundle ID `love.talos.ios` is available to that team.
  The development ID is provisional. If a change is necessary, update the app's
  Debug and Release settings and the script's bundle guard together before creating
  the record. A different team or identifier may change Keychain access.
- An Account Holder, Admin or App Manager should [create or verify the iOS
  record](https://developer.apple.com/help/app-store-connect/create-an-app-record/add-a-new-app/)
  in App Store Connect. Match the bundle ID. Confirm the name, primary language
  and unique SKU. Grant the uploader access to Talos.
- Confirm current export compliance answers for the app and dependencies.
  The app uses system networking and CryptoKit. No exemption is assumed.
  Review the [encryption questionnaire](https://developer.apple.com/documentation/security/complying-with-encryption-export-regulations)
  and update privacy declarations when app or dependency behavior changes.
  Keep credentials in Xcode and Keychain. This flow needs no checked-in keys.

## Signed build and separate upload

Choose a fresh build number for each upload within the current app version. The examples
use build 1 only if it is unused. Set TEAM_ID to the paid team's identifier.

```sh
BUILD=1
python3 scripts/testflight.py archive --team "$TEAM_ID" --build "$BUILD"
```

Automatic signing may contact Apple and manage provisioning. Review the
archive in `build/testflight/<team>/<build>/Talos.xcarchive`. Keep this archive,
its dSYM and the source revision for diagnostics. Archive creation does not upload.

Before uploading, satisfy the [mobile release requirements](../../spec/feat-075-talos-mobile/design.md#integration-questions-and-release-boundaries).
Confirm the login client kind with the Cloud and Gateway owners and record live
acceptance of routing, expiry and logout. Verify tagged Turn inputs through
Connections. Automatic distribution groups may receive a build immediately
after processing, so review group membership before delivery.

Only after explicit approval for the reviewed build, run the following with
the same team and build. It validates and uploads the existing archive without
rebuilding, preserves the build number, and includes symbols.

```sh
python3 scripts/testflight.py upload --team "$TEAM_ID" --build "$BUILD" --confirm-upload
```

The upload is **internal TestFlight only**. This build cannot be used for
external testing or App Store publication.
If delivery is interrupted, check App Store Connect before retrying.

After processing, resolve any compliance questions, add testing notes and
assign the build to the intended [internal group](https://developer.apple.com/help/app-store-connect/test-a-beta-version/add-internal-testers/).
Accept the invitation in TestFlight. Verify sign-in, computer selection,
session history and attachments with an authorized test account. Do not put
credentials or private session contents in testing notes.
