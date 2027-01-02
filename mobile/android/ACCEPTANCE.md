# Android acceptance against the mobile contract

Use the same scenarios as [iOS](../STANDARD.md). Run the Android tests in
[README](README.md) serially on a single emulator. For service checks use
two registered Computers with separate data, Connections, a Docker Server
from main and MockLLM for both model roles. Use a second authorized client
to read back state. Never put a reusable grant in the APK.

The table distinguishes emulator or API observations from test doubles.
It does not certify hardware behavior. Record the exact revisions and
counts with each PR.

| ID | Emulator and SDK checks | Additional coverage or limits |
| --- | --- | --- |
| M01 | Start device authorization, poll, verify and restore identity. | The harness approves the grant. Exercise denial, expiry, cancellation and verification failures in account tests. Check a manual browser round trip separately. |
| M02 | List registered Computers and retry after losing connectivity. | Directory tests cover empty and unavailable results. A cached entry is insufficient for starting a session. |
| M03 | Open profile, workspace, Teams, sessions and the new chat composer. Check the six workspace tools and direct settings entry. | Compare light and dark themes and use enlarged text. |
| M04 | Search history and reopen a pending request. Long-press a session to preview recent messages, rename or pin it. Check that deletion remains in the conversation. | Compose tests cover filters and owner selection. Do not infer a Computer from a title. |
| M05 | Restore a conversation after reconnecting. | Unit tests isolate drafts by account, Computer, project and session, including colliding IDs and late acknowledgements. |
| M06 | Upload and preview scoped PNG and Markdown files, then send an image in both scopes. | Compose tests revalidate file-only drafts. Separately check camera apps, cloud photo providers and large files. |
| M07 | Read effective permissions, confirm a change and read back. | Check the warning and rejected changes. A model switch must not retain elevated access. |
| M08 | Run a delayed turn, leave and return. Exercise queue operations, steer rejection and interruption through the SDK. | Verify the original turn in server history. A lost receipt must not trigger a second send. |
| M09 | Resolve a pending request from a second client and answer a question on Android. | Confirm that stale controls disappear without tapping them. |
| M10 | Exercise Goal pause, resume and clear, two independent Loops, child details and Swarm decisions. | Check stale revisions and mode exclusion. Delegated subagents remain read-only. Verify that `/side` creates an independent conversation, then reopen it and stop its exact turn while the parent runs. |
| M11 | Send to two members, inspect each receipt and open the same peer again for a later exchange. | Check sender identity, message order, direct chat and return to the selected receipt. |
| M12 | Validate project directories, rename, check Git checkout, upload, preview and reject a cross-scope reference. Check day groups, search beyond the current project, filter files and stage a reference without sending. | Duplicate names must not affect file identity. |
| M13 | Read Skills, MCP, installed plugins and memory search. | Empty live collections do not prove writes. Compose tests cover plugin selection and denied or failed memory reads. |
| M14 | Open a Goal or Loop draft from automation without sending. Read active, ended and built-in tasks, then compare session controls against server state. | Test lost receipts and cancellation of the stop confirmation separately. |
| M15 | Read Computer usage and policy, change the policy and restore it. | Account for unavailable dimensions and missing days. Check theme and language persistence in Compose. |
| M16 | Sign out and remove temporary registrations. | Test identity replacement and revocation with account doubles. A second Computer is not a second account. |
| M17 | Submit new ordinary and project chats. | Exercise provider switching, incompatible files and automation text requirements in Compose. |
| M18 | Read provider and model settings and reject a mismatched binding. | Third-party sign-in requires a configured provider. |
| M19 | Create a member by name with the current team, Talos and the default model, then reopen the roster. | Verify additional provider choices only when installed. |
| M20 | Submit two steering messages during a delayed turn and reconnect. Withdraw the first and replay the same request. | Check the second remains pending and the parent keeps running. Interrupt and verify the surviving input is marked undelivered. |
| M21 | Ask a child to report to a running parent. | The report is read-only. A user message with the same text remains a user message. |
| M22 | Open Teams across Computers with overlapping team IDs. Search by member, then return to the same query. | Check offline Computers separately. Confirm updates affect only the selected Computer. |
| M23 | Switch reasoning effort and read back the session. | Check a light app on a dark system, the reverse, long labels and locked selections. |
| M24 | Exercise a rejected team request. Edit the original question without automatically resending it. | Preserve existing drafts and attachments. A handoff without a reply is not a failure. |

On hardware repeat foreground recovery across screen lock, vendor battery
restrictions and a cellular handoff. Check key storage after reboot, real
camera capture and photo grants, touch ergonomics and accessibility with
the device owner's consent. Keep push delivery separate until a supported
service is available.
