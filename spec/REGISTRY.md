# Spec Registry

This file owns spec ID allocation. Update it in the same change that creates, archives, or reserves a spec directory.

Run `python3 scripts/check_spec_registry.py --next feat` to display the next feature number.

## Active Specs

| ID | Directory | Status |
| --- | --- | --- |
| feat-075 | [Talos Mobile clients](feat-075-talos-mobile/design.md) | draft |
| feat-074 | [Side chats in Session details](feat-074-session-side-chat/design.md) | active |
| feat-073 | [Pending steering in the conversation](feat-073-pending-steering/design.md) | active |
| feat-072 | [Settings: Browser, Git, and Worktrees Management](feat-072-settings-git-worktree-browser/design.md) | draft |
| feat-071 | [Shared Worktrees for Kernel and ACP](feat-071-shared-worktrees/design.md) | active |
| fix-014 | [Kernel Turn context across user actions](fix-014-kernel-turn-recovery/design.md) | active |
| feat-070 | [Talos Client and the Gateway API](feat-070-talos-client/design.md) | draft |
| feat-069 | [Session Artifacts and explicit delivery](feat-069-session-artifacts/design.md) | draft |
| docs-001 | [ACP capability matrix](docs-001-acp-capability-matrix/design.md) | active |
| feat-068 | [Session Swarm and shared board](feat-068-swarm-agent-teams/design.md) | draft |
| feat-067 | [Agent Work and authorized Session communication](feat-067-agent-work/design.md) | draft |
| feat-066 | [ACP capability completion for Codex, Claude and Agy](feat-066-acp-capability-completion/design.md) | implemented |
| refactor-059 | [Agent Prompt Builder](refactor-059-agent-prompt-builder/design.md) | verified |
| refactor-058 | [Extract the shared Agent Harness](refactor-058-harness-extraction/design.md) | active |
| refactor-057 | [Connections cutover and one-time local upgrade](refactor-057-connections-cutover/design.md) | active |
| refactor-055 | [ACP connection boundary](refactor-055-acp-connection-boundary/design.md) | draft |
| refactor-054 | [One selected Computer per machine operation](refactor-054-selected-computer/design.md) | implemented |
| feat-064 | [Personal Agents management](feat-064-personal-agents/design.md) | active |
| feat-065 | [Third-party Agent Providers through ACP](feat-065-acp-harness/design.md) | draft |
| feat-063 | [Session file access and composer placement](feat-063-session-preview-and-composer/design.md) | active |
| feat-060 | [Browser automation benchmarks](feat-060-browser-automation-benchmarks/design.md) | active |
| feat-059 | [Phase two benchmark execution](feat-059-benchmark-execution/design.md) | active |
| feat-058 | [Portable benchmark runs and official artifacts](feat-058-portable-benchmark-runs/design.md) | active |
| feat-057 | [Session ownership](feat-057-session-ownership/design.md) | active |
| feat-056 | [Plugin lifecycle and local packages](feat-056-plugin-lifecycle-and-packages/design.md) | verified |
| feat-055 | [Local Talos Agent benchmarks](feat-055-local-agent-benchmarks/design.md) | verified |
| feat-053 | [Session Goal and Loop](feat-053-session-goal-loop/design.md) | verified |
| fix-013 | [Subagent Turn admission](fix-013-subagent-admission/design.md) | implemented |
| fix-012 | [Capture contention and terminal logging lifetime](fix-012-capture-and-tui-shutdown/design.md) | active |
| feat-052 | [Turn trajectory and model request inspection](feat-052-turn-trajectory/design.md) | active |
| fix-011 | [Custom model stream reliability and reasoning controls](fix-011-qwen-stream-reliability/design.md) | implemented |
| feat-051 | [Session-bound unified resource preview](feat-051-unified-preview/design.md) | verified |
| feat-050 | [Desktop managed browser tabs](feat-050-desktop-browser-tabs/design.md) | active |
| feat-049 | [Official MCP plugin delivery](feat-049-official-mcp-plugin-delivery/design.md) | implemented |
| feat-048 | [Custom provider connections and model selection](feat-048-custom-llm-providers/design.md) | implemented |
| fix-009 | [Bounded tool results and Bash output logs](fix-009-bash-output-logs/design.md) | active |
| fix-008 | [MCP exit cleanup on Darwin](fix-008-mcp-exit-cleanup/design.md) | implemented |
| feat-047 | [Built-in browser MCP and Docker desktop](feat-047-browser-computer-desktop/design.md) | implemented — superseded in part by feat-050 and refactor-056 |

## Reserved IDs

| ID | Owner | Reason |
| --- | --- | --- |
| refactor-045 | Existing independent design branch | Allocated outside main; do not reuse. |
| fix-010 | `docs/worker-memory-ownership` | Separate unmerged Memory/Dream parsing and retry proposal; do not reuse its allocated ID. |

## Archived Specs

The [archive](archive/) owns retired IDs.

- May 8, 2026: archived implemented legacy designs `feat-001` through `feat-019`, `fix-001` through `fix-003`, and `refactor-001` through `refactor-017`.
- December 29, 2026: archived retired Sync, Managed Talo, and Worker-era specs (`feat-042` through `feat-046`, `feat-054`, `feat-061`, `feat-062`, `fix-007`, `refactor-046` through `refactor-053`, and implemented `refactor-056`).
