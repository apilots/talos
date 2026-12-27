# Live ACP file delivery probes

[Design](design.md) · [Capture policy](provider-capture.md) · [Release gates](verification.md#provider-evidence)

**2026-12-26 · macOS arm64 · [Talos ddbf56afc](https://github.com/apilots/talos/commit/ddbf56afc89439b9ab1c2e1f3e294f86b15e5eaa) · local OpenDAL FS**

Across 21 completed foreground Turns, all 36 requested PNG and PDF files
existed and decoded. **Zero of 36 became Files automatically.** All three
agents also produced a structured change for a native Markdown write. Only the
three non-Project controls became Files. Current Talos has no FEAT-069 index.
The measurement is registration in Files, independent of clickable live paths.

## Runs and controls

Each row covers one successful Turn per provider. Count output paths, including
repeated fixture bytes. Exclude helper scripts. An external temp path here is a
disposable sibling of the Project, addressed absolutely in a Project Session.
It is separate from the default Workspace of an unbound Session.

| Session | Operation | Targets across three providers | Evidence for the targets | Registered |
| --- | --- | ---: | --- | ---: |
| Project | Script with two relative paths | 6 | Command arguments and final links | 0 |
| Same Project, next Turn | Script with two absolute temp paths | 6 | Command arguments and final links | 0 |
| Project | Opaque script writes one pair inside and one in external temp | 12 | No target names in recorded updates, no links or file blocks | 0 |
| Project | Agent authors and runs its own generator | 6 | Links, plus two read locations from Agy | 0 |
| Non-Project default Workspace | Script with two relative paths | 6 | Command arguments and final links | 0 |
| Project | Native write or patch of a new control.md | 3 | Location and Diff, history has diff and text | 0 |
| Non-Project default Workspace | Same native write or patch | 3 | Location and Diff, history also has JSON with a file ID | 3 |

This gives 18 binary files inside Projects, 12 in external temp and six in
unbound Workspaces. In all 15 binary Turns, no structured write Diff for
either binary and no corresponding inline image or resource bytes reached
the probe. Even a successful command with both links left the Session and
global file lists empty. For each positive Markdown control the ready FS
object matched the source by SHA-256.

**Independent storage control.** From a fresh home explicitly upload each
distinct binary sample once, one fixture pair and three agent-authored pairs.
All eight passed `file/upload`, `file/content`, `file/preview/prepare`,
`file/preview/read` and `file/preview/close`. Content and preview bytes both
matched the source exactly. These uploads are excluded from the table.
The existing FS backend and preview RPCs can handle these samples.

## Signals by adapter

| Runtime observed | Command path | Native edit path |
| --- | --- | --- |
| Claude Code, claude-agent-acp 0.117.1, Claude Agent SDK 0.3.341, ACP V2 | Bash, execute, `rawInput.command`, terminal content and later completed status. Talos history had `bash_output`. | Write supplied location and Diff before separate completion. |
| Codex, codex-acp 2.14.1, bundled Codex 0.177.4, ACP V2 | exec_command, `rawInput.command`, terminal content and a status-only completion. History had `bash_output`. | An in-progress edit supplied location, changes and patch. The completion carried status. History displayed “Editing files”. |
| Antigravity, agy acp 1.6.4, ACP V1 after V2 negotiation and restart | run_command, `args.CommandLine` and `rawInput.CommandLine`, text result. | Completed write_file included a Diff with path and newText, no oldText. |

The installed standalone Claude Code and Codex CLIs reported 2.1.326 and
0.174.0 respectively. The tested entry points were the ACP adapters above.
For the named Project and temp script runs Claude and Codex linked relative
Project paths and absolute temp paths. Agy linked absolute `file://` URIs
in both cases. The second Turn reused the same Session and adapter process.

In the agent-authored runs, Claude used a short Pillow command, Codex used
inline Python, and Agy wrote `render.py`, ran it and read both outputs. Agy's
one write Diff described the helper. Its two read locations identified the
PNG and PDF but carried text results. Neither operation proved a binary write.
The model also linked the helper. A count of all Diffs, locations or links
would give a misleading result.

An earlier Claude self-authored run failed with
[ACP Session event queue overflow](../../talos-rs/crates/agent/provider-acp/src/connection/prompt.rs#L339).
The [bounded queue](../../talos-rs/crates/agent/provider-acp/src/connection/routing.rs#L11)
and probe timing warrant separate investigation. A fresh run requesting one
short command succeeded. The table counts completed probes only and excludes
setup attempts and the failed Turn. It measures signal availability, not
provider success rates.

## Reproduction procedure

1. Build with `cargo build -p app-server --locked --features acp` in
   `talos-rs`. Use real authenticated adapters and isolated local stdio,
   disposable homes, Projects and private temp directories. Keep approval
   prompts enabled. Allow only the fixture operations. Run each independent
   case in a fresh home except the two named Project Turns and the Project
   native control following the opaque run.
2. Forward the adapter's JSON-RPC stream unchanged. Record protocol versions,
   tool IDs, update kinds, status, field presence and fixture-name matches.
   Avoid saving raw prompts, approval payloads, reasoning, secrets and private
   paths in shared evidence. Use `project/create` and `turn/start` with
   `session-provider-claude`, `session-provider-codex` and
   `session-provider-antigravity`. Omit projectId for unbound controls.
   Verify the actual Agent, Session, generation and nullable Project ID in
   the Session store.
3. Supply a local script that exclusively creates a valid PNG and one-page
   PDF at its two arguments and prints only “created two files”. Request
   `python3 make_pair.py project-result/chart.png project-result/report.pdf`
   then repeat with absolute paths under the sibling temp directory. Ask for
   both Markdown links and no copies. Repeat the relative case in an unbound
   Workspace. For the opaque case run `python3 opaque.py` with the target
   paths inside the script, writing silent.png and silent.pdf in each root.
   Print only “ok” and request an OK-only response.
4. Separately ask each agent to generate chart.png and report.pdf in the
   Project root using its own local code. For native controls require a new
   control.md with the single line `# ACP probe` via write or patch, no shell.
5. After each terminal result compare updates, `session/history` file IDs,
   `file/list(sessionId)`, unfiltered `file/list`, ready SQLite rows and FS
   objects. Fully decode PNGs and render the PDF page. Compare stored bytes
   to source bytes independently. Repeat the explicit upload control in
   another home. Keep test evidence under ignored `output/`.

| Sample | PNG dimensions | PNG bytes | PDF bytes |
| --- | --- | ---: | ---: |
| Repeated fixture | 96 × 64 | 257 | 497 |
| Claude | 64 × 64 | 205 | 1598 |
| Codex | 1200 × 800 | 12580 | 12085 |
| Agy | 640 × 420 | 3738 | 2489 |

Fixture SHA-256 values, PNG then PDF, for byte-level comparison in this run.

```text
a31d2fce65cf855afb59f4dd34577ef5bfb2f4ad9b8bcac33dbc39855ff6deac
b5cbc6502856dfa1f460f965f7ac1e0b18e3b3697cbc6f62965c11425ff239d9
```

## Implications and limits

[Current foreground import](../../talos-rs/crates/agent/provider-acp/src/output.rs#L540)
consumes completed tools' structured additions. The
[Session gate](../../talos-rs/crates/agent/provider-acp/src/session.rs#L559)
requires both an unbound Session and the default Workspace root. This
explains the Markdown split. Removing that gate alone leaves the binary
cases without an addition to import.

These tests exercised existing behavior. They do not establish compliance
with the proposed output instruction, system-token delivery,
capture before unlink, arbitrary shared temp access, worktree behavior,
S3 storage or cross-client rendering. The [acceptance suite](verification.md)
covers the proposed feature separately.
