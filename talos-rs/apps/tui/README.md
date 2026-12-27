# Talos Terminal

[Chinese](README_zh.md)

`talos-tui` builds the public `talos` terminal binary. Interactive TUI and
non-interactive `exec` use the embedded runtime. Management commands use
the [CLI library](../cli) and connect to a running Gateway through the Rust SDK.

## Usage

Install the latest target-specific release bundle:

```bash
curl --proto '=https' --tlsv1.2 -fsSL \
  https://talos.love/install.sh | sh
```

The installer keeps immutable release resources outside `$TALOS_HOME`. See
[the installer documentation](../../../deploy/install/README.md) for version
pinning, paths, and installation E2E coverage.

```bash
# Open the interactive TUI. This is the default when no command is provided.
cargo run --manifest-path talos-rs/Cargo.toml -p talos-tui --bin talos

# Explicitly open the interactive TUI.
cargo run --manifest-path talos-rs/Cargo.toml -p talos-tui --bin talos -- tui

# Execute one task in command mode.
cargo run --manifest-path talos-rs/Cargo.toml -p talos-tui --bin talos -- exec "hello"

# Reuse a session in command mode.
cargo run --manifest-path talos-rs/Cargo.toml -p talos-tui --bin talos -- exec --session <session-id> "continue"

# With a signed-in host running, list models and sessions.
cargo run --manifest-path talos-rs/Cargo.toml -p talos-tui --bin talos -- models
cargo run --manifest-path talos-rs/Cargo.toml -p talos-tui --bin talos -- session list
```

## Command mode

Supported commands:

- `exec`: start one agent turn and render timeline output to stdout/stderr.
- `models`: list available models.
- `session list`: list recent sessions.
- `session info <session-id>`: show session metadata.
- `session set-model <session-id> <model>`: update the session model.
- `status` shows the Gateway's model count and your primary Session count.
- `plugin` manages Skills, marketplace sources and MCP installations.
- `goal`, `loop` and `automation` operate on existing Sessions and Jobs.

### Migration for existing scripts

Keep one signed-in Desktop, Server, TUI or Exec host running in the same
`TALOS_HOME`. A management command exits with an error if no host is available,
the profile is ambiguous or login has expired. It never opens a browser.
For another Gateway, supply both options before the command. Use HTTPS outside
loopback and pass a user token through stdin. For example, with a protected file

```bash
talos --gateway https://gateway.example.org --token-stdin status < "$TOKEN_FILE"
```

Help, version and argument parsing work without a running host.

### Interrupted runs

Use `talos exec --events FILE "hello"` to create a JSONL journal. The
[CLI](src/cli/trajectory.rs) flushes each lifecycle event, completed message
block and usage update as an `AgentEvent`. Token deltas are omitted. Protect
the journal like `--transcript` because it can contain model and tool content.

If execution stops mid-write, retain complete lines and flag the truncated
tail. The journal supplements the final `--trajectory` export. [Bench](../../../docs/reference/BENCHMARKS.md)
marks interrupted runs in ATIF and leaves unreported usage unknown.

## Interactive TUI mode

The TUI supports:

- Chat and streaming timeline rendering.
- Model selection and model switching.
- Session history and session switching.
- Tool execution status panels.
- Slash commands such as `/models`, `/sessions`, `/status`,
  `/compact`, `/clear`, and `/quit`.

## Runtime

TUI and Exec run the embedded Talos runtime in process. They expose an
authenticated TLS endpoint on an ephemeral loopback port for management
commands in the same Talos Home. No app-server child process is required.

## Swarm

In an eligible Session, enter `/swarm <objective>` to preview a plan. With a
native Provider, press **T** to use Talos or **P** to send the literal command
to the Provider. Esc cancels the choice. If Swarm is disabled, the Provider
receives its command directly. `talos exec` always sends literal text.

Review the responsibilities, dependencies and cost warning. With the composer
empty, press **Ctrl+Y** to confirm the displayed revision, **Ctrl+N** to reject
it, or **Esc** to leave it pending. Use `/swarms` to list tasks and
`/swarms <task ID>` to reopen a plan and check member progress and the latest five board posts.
Press **Ctrl+N** on a reopened active task to cancel it.

The CLI uses the same Gateway. Reuse a request ID only for retries of the
same action. Replace the revision numbers below with those you reviewed.

```bash
talos swarm start --session SESSION_ID --request-id start-1 "Verify the release"
talos swarm list --session SESSION_ID
talos swarm confirm --session SESSION_ID --task TASK_ID --objective-revision 1 --plan-revision 1 --request-id confirm-1
talos swarm board --session SESSION_ID --task TASK_ID --limit 20
```

## Goal, Loop and Automation

`/goal` and `/loop` use the same command contract as the other clients. Enter or
Tab in slash suggestions selects a one-message mode. Send the objective in the
original composer, or submit `/goal <prompt>` or `/loop <prompt>` directly.
Both carry the existing System Skill selection through the normal Turn or queue
input. Alt+Backspace clears only
the mode and keeps the prompt. Successful send/queue consumes the mode; failures
keep the draft. To inspect a bare `/goal` or `/loop`, dismiss suggestions with Esc
and press Enter. Full commands such as `/loop 5m check CI` submit the unchanged `5m check CI` prompt with the selected System Skill. Slash selects a mode, not a schedule; the model interprets the request, and creation has no interval form. Named CLI `--every` / `--dynamic` flags directly build typed actions without composing slash text.

Ctrl+G expands the shared task/waiting list. Select a task, use Enter to
pause/resume a Goal or stop a Loop, `e` to edit, and `d` to clear. Goal edits keep
the existing token budget. Loop edits use Tab for fixed/model-decided mode and
Ctrl+Up/Down for integer minutes (minimum one); they affect subsequent execution.
The original Ctrl+Q queue actions remain: ordinary input during Goal/Loop execution
queues first, and explicit row Steer targets the same running Turn. Waiting user
actions keep their original admission rules.

`/automation` lists caller-owned tasks, `/automation ended` includes ended tasks,
and `/jobs COMPUTER_ID list|pause|resume|run-once [JOB_ID]` uses the actual
Computer/instance ownership API. Jobs are not model Tools or role-based UI controls.

Only an admitted Input with exact stored message identity gets a small Goal/Loop
footer. Later ordinary Steer messages do not. Native scrollback already printed by
the terminal is not rewritten or duplicated to add late metadata; normal history
reload restores its precise footer. New automatic Inputs read existing active
metadata as early as the original reconnect path permits.

Goal time spans creation to now, including pauses and later Turns; completed Goals freeze at their stable completion update timestamp. A Loop shows elapsed time only for its exact admitted Input in the current Turn, otherwise its next time or ended result. A model-decided Loop with no known next time says `model-decided`, which does not promise a scheduled wakeup. Fixed Loops have no uniform expiry; model-decided Loops may stop through their normal settlement. These are display projections, not client schedulers.

Completed, stopped and cleared tasks leave the composer panel automatically;
active or paused Goals and active Loops remain. Use `/goal` or `/automation ended`
to inspect completed records without keeping a task in the composer.

Named command equivalents require an existing Session:

```bash
talos goal --session SESSION_ID start "Fix the failing checks"
talos goal --session SESSION_ID edit "Include the new acceptance criterion"
talos goal --session SESSION_ID pause
talos goal --session SESSION_ID resume
talos loop --session SESSION_ID start --every 5 "Check CI"
talos loop --session SESSION_ID start --dynamic "Watch for meaningful changes"
talos loop --session SESSION_ID edit LOOP_ID --every 2 "Check CI and report changes"
talos loop --session SESSION_ID stop LOOP_ID
talos automation list --ended
talos automation jobs --computer COMPUTER_ID list
```

`goal start`, `goal resume` and `loop start` require a running scheduler
on Desktop or Server. The CLI prints the accepted receipt and observes only
that Goal or Loop. Ctrl-C stops observation. The host continues accepted work
until it ends or you explicitly pause or stop it. Hosts without a scheduler
reject these starts before changing a definition. TUI slash commands retain
their foreground behavior. Ordinary TUI and Exec startup never starts a scheduler.
