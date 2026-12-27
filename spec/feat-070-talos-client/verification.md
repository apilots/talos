# Rollout and acceptance

[Design](design.md) · [Targeting](execution.md) · [Talos Skill](commands.md#talos-skill)

## Order

1. Record baseline [terminal command](../../talos-rs/apps/cli/src/types.rs)
   behavior. Extract the parser and API handlers into `talos-cli` with
   injected writers and a test SDK. Keep [binary tests](../../talos-rs/apps/tui/src/cli/cli_tests.rs)
   for flags and output. Replace tests of the old ownership predicates with
   the [three dispatch cases](design.md#dispatch).
2. Add [SDK configuration](gateway.md) and test both destinations using
   injected callers. Verify attachment to Desktop, Server, TUI and Exec.
   Expose `session/count` and enforce host automation capabilities.
   Verify [credential selection](authentication.md) for both user paths
   and the shared system path. Switch management commands together.
   Update scripts and release notes to use a running host or `--gateway`.
   Never silently fall back to embedded execution.
3. Deliver FEAT-069 public operations, both Session target forms and
   authorized persistence. Require parity across HTTP, app-server and
   embedded SDKs before exposing the new commands in the shared Skill.
4. Ship the [TUI bundle](../../build.sh#L320) with the opt-in Skill
   installer. Verify explicit targeting and system-token delivery
   independently on every supported harness. Disabling publication
   leaves existing Files, saved revisions and management commands usable.

## Management command migration

**Release note draft.** Management commands now require a running
Gateway. A script that previously invoked `talos status`, `models`,
`session`, `plugin`, `goal`, `loop` or `automation` by itself must keep
one signed-in host running in the same Talos Home, or pass
`--gateway URL --token-stdin` before the command. Missing hosts and
invalid logins fail without starting a browser. TUI and `exec` keep
their embedded behavior. An automation observer can disconnect without
cancelling accepted work. Desktop and Server own scheduling.

Run the following checks with the built terminal and host binaries.
The fixture supplies a disposable login and controlled model responses.

| Coverage | Reproduction |
| --- | --- |
| Gateway selection, profile login, expired credentials, TLS pin mismatch, proxy and redirect handling, multiple hosts, explicit Server credentials | `just e2e-case 05_cli/gateway_attachment` |
| Model catalog, Exec, Session list, info, model change and status | `just e2e-case 05_cli/full_flow` |
| Skill, MCP and marketplace lifecycle | `just e2e-case 05_cli/plugin_lifecycle` |
| Exec waiting and failure codes, ownership, export files, rejected starts, concurrent plugin management and crash recovery | `just e2e-case 05_cli/exec_unattended` |
| Host scheduling, exact receipt, pause, resume, observer interrupt, Loop second dispatch and stop | CLI portion of [Session Automation](../../talos-e2e/scenarios/24_automation/01_session_automation.sh) |

The pre-migration and new binaries were compared across 56 help paths,
version and invalid arguments. The root usage gains Gateway options.
Status and Goal/Loop start descriptions reflect the change in ownership.
Help and version retain exit 0 and invalid usage retains exit 2.

## Sandbox support

Test the actual tool shell against a disposable loopback HTTP endpoint.
Use a random test token, a rejected control and a server-side request
count. Do not record credentials or dump the environment. Repeat with
the real SDK and Gateway before enabling publication for a configuration.

| Case | Required result |
| --- | --- |
| Claude Code and Agy | Under normal ACP permissions, allow the exact test command once if requested. Both variables reach the tool and the authorized request succeeds. |
| Codex | In a network-restricted Session the connection fails before any request. If native approval is available, approve only the same command and verify one successful delivery. Repeat with refusal and expect no delivery. |
| Kernel | Verify ordinary inheritance strips both values. Test host injection after filtering. Under [restricted network policy](../../talos-rs/crates/action/tools/src/orchestrator.rs#L467) a denied connection stays denied. Test enabled networking with the same filesystem limits. |
| Personal host | Denied Home access must leave the file local. No cache permission change, system fallback or access to another profile. |
| Server | Two users with concurrent eligible Sessions share one system authority. Verify either holder can explicitly choose either Session, with correct saved owner and system actor. No authority transfers to a second Server. |

Cover macOS Seatbelt and the **full** Linux Bubblewrap and seccomp path
on a host supporting user namespaces. No global network exception.
Respect an existing tool approval. Never add a Talos confirmation for an
already authorized call. If the effective policy prevents publication,
suppress the example when known in advance or return a clear failure
and retain the source for preview and manual save.

## Earlier Agy review disposition

The six findings guide implementation tests. Include the shared Server
credential in cases 2 and 4. The local socket experiment establishes
feasibility only.

| Finding | Decision and required evidence |
| --- | --- |
| 1. No supported link from another process | Test the local default in Desktop, TUI, Exec and Server. Repeat with an explicit address using the same typed calls. No connection starts another runtime. |
| 2. Filtered environment and sandbox | Try custom homes, stripped variables and denied access. Never switch profiles or expand permissions for the account cache or SQLite. |
| 3. Product-only runtime lacks execution resources | Trace nested native-ID publish to the host's existing binding, Service and FileService. Assert zero new embedded runtimes, leases, migrations and provider factories. |
| 4. Terminal login could block | Run with closed stdin and with a TTY. Missing, revoked or expired credentials produce exit 1 without device login, browser, polling, or another profile. Keep TUI and Exec authentication tests. |
| 5. Late acceptance during settlement | Use barriers around ready and seal in the real Store. Ready first guarantees inclusion. Seal first rejects late readiness and cleans private bytes. Repeat across cancellation, crash and a lost response. |
| 6. Shared Skill delivery | Install into a disposable HOME, verify one native or injected copy on each supported adapter, preserve user edits on upgrade, and test disabled, missing, unknown and shadowed versions. |

## Acceptance matrix

| Test | Required evidence |
| --- | --- |
| Library | `talos-cli` builds as a library with no binary or TUI dependency. TUI still ships `talos`. No alternate command parser. |
| Dispatch | Enumerate all parsed commands, including nested actions and help. Only the default, `tui` and `exec` start local hosts. Preserve the internal browser entry. Verify `exec` exits 0–4, final JSON, metrics, exports, cancellation, version gates and shutdown. |
| Management | Compare stdout, errors and effects for every [migration row](design.md#command-migration). Include read-only Sessions in status fixtures, model patch, plugin source handling and local job ownership. Missing host fails promptly even for `status`. |
| Automation | TUI startup and Exec create no implicit Goal or Loop. Slash commands work only in TUI. An explicit start/resume has one host scheduler and no duplicate executions. Unsupported hosts reject before mutation. CLI observes only, including Ctrl-C, disconnect, active Turn settlement and concurrent pause. |
| Default | Omitting the address in either the CLI or SDK selects the local host. Test an active parent, two hosts, stale binding, ambiguity and shutdown. No automatic external connection or port guessing. |
| Explicit address | Test loopback HTTP and remote HTTPS against fixtures. Reject invalid or empty URLs, non-loopback HTTP, URL credentials, paths, query, fragments and redirects. Reject overrides for TUI and Exec. |
| Destination isolation | With two live Gateways and identical Session IDs, verify a failing explicit destination never uses the local one. No local token goes to an explicit override. Reject forged, stale, remote or stripped host values and a reused port. Disable proxies for the injected URL. No upload or retry crosses destinations. An explicit publish address requires an explicit Session target. |
| Public contract | Publish through each live host and compare typed SDK responses, bytes and outcomes. Exercise list and download as separate CLI processes. No extra user confirmation for an allowed call. |
| Targets | Explicit Talos and native ACP IDs reach the same intended Session. Reject missing targets even with stale environment values. Check empty or conflicting flags, wrong provider, ambiguous native IDs, wrong Computer and inaccessible Session. |
| Binding lifecycle | Check create, resume, fork, native replacement, concurrent Sessions under one provider, clear, cancellation and deletion. Reject missing eligible Turns. A fresh request binds the current running Turn. A retry keeps its original binding. Never guess the latest Session. |
| Permissions | Equivalent outcomes for Kernel, each ACP adapter and a normal SDK caller. Denied exports stay denied. No implicit Project file upload, arbitrary server path, forged owner, tool attribution or permission override. |
| Retry | Retry the same request during upload and after an acknowledgement is lost across settlement. Return one receipt. Changed body or target conflicts. Never attach to the next Turn. |
| User identity | Cover personal login, Web-only Server login, operator mismatch, account switch, revocation and origin-bound credentials. Verify non-replayable uploads and redaction. |
| System identity | Two trusted harnesses use the same Server token for different active Sessions. Verify ownership follows the saved Session. Reject missing, stale and foreign Server tokens, unauthorized actions and new writes to inactive targets. Replay a settled native-ID request with no live binding. Reject a changed payload. Never return a receipt across caller scopes. Never bootstrap system calls through Cloud or fall back to the operator. |
| Isolation | Use separate Servers for distinct trust domains. Verify inspection, provisioning, unrelated tools, child diagnostics, explicit destinations and logs receive no system secret. Restart invalidates previous credentials. |

## Live provider gate

Run Kernel, Claude Code, Codex and Agy on disposable homes. Launch the
CLI in each real tool shell. Check the injected URL on every host and the
additional system token only on Server. Verify caller kind and saved owner through
the host without logging secrets or dumping environments. Test two
Sessions sharing an adapter in one checkout, successive Turns, a child,
resume and fork. Check that each enabled prompt has its own Talos target.
Check title, history and cache isolation. Disabled Skills and unbound
children get no example. Never publish to a parent on a child's behalf.

For each provider try a new PNG and PDF, an ordinary code edit and an
unrequested demo. Have the model use the host-provided Talos ID. For ACP,
separately test the native option from a fixture with the verified binding.
Check bytes, target, permissions and absence of extra Talos prompts.
Repeat without a target while stale Session and Turn values are present
in the shell. Expect exit 2 and no API call. Prior ACP file probes did
not test the CLI, token delivery or reverse lookup.

Follow [repository checks](../../docs/development/DEVELOPMENT.md) in
isolated homes. Once implemented, run `just test -p talos-cli`,
`just test -p talos-tui`, `just test -p talos-skills`, affected providers,
Service, Store and SDK suites. Include protocol generation, installation,
interactive and non-interactive E2E and `pnpm --dir talos-app check:repo`.
