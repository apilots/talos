# Spec Registry

This file owns spec ID allocation. Update it in the same change that creates, archives, or reserves a spec directory.

Run `python3 scripts/check_spec_registry.py --next feat` to display the next feature number.

## Active Specs

| ID | Directory | Status |
| --- | --- | --- |
| feat-071 | [Shared Worktrees for Kernel and ACP](feat-071-shared-worktrees/design.md) | active |
| fix-014 | [Kernel Turn context across user actions](fix-014-kernel-turn-recovery/design.md) | active |
| feat-072 | [Talos Mobile clients](feat-072-talos-mobile/design.md) | draft |
| feat-070 | [Talos Client and the Gateway API](feat-070-talos-client/design.md) | draft |
| feat-069 | [Session Artifacts and explicit delivery](feat-069-session-artifacts/design.md) | draft |
| docs-001 | [ACP capability matrix](docs-001-acp-capability-matrix/design.md) | active |
| feat-068 | [Session Swarm and shared board](feat-068-swarm-agent-teams/design.md) | draft |
| feat-067 | [Agent Work and authorized Session communication](feat-067-agent-work/design.md) | draft |
| feat-066 | [ACP capability completion for Codex, Claude and Agy](feat-066-acp-capability-completion/design.md) | implemented |
| refactor-059 | [Agent Prompt Builder](refactor-059-agent-prompt-builder/design.md) | verified |
| refactor-058 | [Extract the shared Agent Harness](refactor-058-harness-extraction/design.md) | active |
| refactor-057 | [Connections cutover and one-time local upgrade](refactor-057-connections-cutover/design.md) | active |
| refactor-056 | [Single-node Talos Server and Talos Connections](refactor-056-server-worker-boundary/design.md) | draft |
| refactor-055 | [ACP connection boundary](refactor-055-acp-connection-boundary/design.md) | draft |
| refactor-054 | [One selected Computer per machine operation](refactor-054-selected-computer/design.md) | implemented |
| refactor-053 | [Worker ownership of machine-local operations](refactor-053-worker-ownership/design.md) | draft |
| refactor-052 | [Post-271 architecture upgrade and redundancy cleanup](refactor-052-post-271-architecture-and-simplification/design.md) | implemented |
| refactor-051 | [Architecture upgrade](refactor-051-architecture-upgrade/design.md) | draft |
| refactor-050 | [代码库去冗余与样板收敛](refactor-050-codebase-simplification/design.md) | draft |
| refactor-049 | [Worker business modules](refactor-049-worker-business-modules/design.md) | implemented |
| feat-064 | [Personal Agents management](feat-064-personal-agents/design.md) | active |
| feat-065 | [Third-party Agent Providers through ACP](feat-065-acp-harness/design.md) | draft |
| feat-063 | [Session file access and composer placement](feat-063-session-preview-and-composer/design.md) | active |
| feat-062 | [Worker outbound WebSocket](feat-062-worker-outbound-websocket/design.md) | implemented |
| refactor-048 | [Worker Turn JSONL and Session Fork](refactor-048-incremental-session-history/design.md) | draft |
| refactor-047 | [Embedded Worker library calls](refactor-047-embedded-worker-library/design.md) | implemented |
| refactor-046 | [Talos 产品架构与数据归属](refactor-046-worker-session-execution/design.md) | draft |
| feat-061 | [Worker tool PATH resolution](feat-061-worker-tool-path/design.md) | draft |
| feat-060 | [Browser automation benchmarks](feat-060-browser-automation-benchmarks/design.md) | active |
| feat-059 | [Phase two benchmark execution](feat-059-benchmark-execution/design.md) | active |
| feat-058 | [Portable benchmark runs and official artifacts](feat-058-portable-benchmark-runs/design.md) | active |
| feat-057 | [Session ownership](feat-057-session-ownership/design.md) | active |
| feat-056 | [Plugin lifecycle and local packages](feat-056-plugin-lifecycle-and-packages/design.md) | verified |
| feat-055 | [Local Talos Agent benchmarks](feat-055-local-agent-benchmarks/design.md) | verified |
| feat-054 | [Talo managed AI assistant](feat-054-managed-talo/design.md) | implemented |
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
| fix-007 | [Log noise and Sync ACK overhead](fix-007-log-sync-overhead/design.md) | retired with Sync |
| feat-047 | [Built-in browser MCP and Docker Worker desktop](feat-047-browser-computer-desktop/design.md) | active |
| feat-046 | [Computer registration deletion](feat-046-computer-registration-deletion/design.md) | implemented |
| feat-045 | [Computer topology](feat-045-computer-topology/design.md) | implemented — [review and acceptance evidence](https://github.com/apilots/talos/pull/28) |
| feat-042 | `feat-042-distributed-agent-execution` | implemented |
| feat-043 | `feat-043-computer-workspace` | implemented |
| feat-044 | [Talos integration](feat-044-talos-sync/design.md); [independent Sync](https://github.com/apilots/talos-sync/blob/2009733813c9a5416a8b1530580809af1385ec75/spec/feat-044-talos-sync/design.md) | retired — [historical acceptance](feat-044-talos-sync/verification.md) |

## Reserved IDs

| ID | Owner | Reason |
| --- | --- | --- |
| refactor-045 | Existing independent design branch | Allocated outside main; do not reuse. |
| fix-010 | `docs/worker-memory-ownership` | Separate unmerged Memory/Dream parsing and retry proposal; do not reuse its allocated ID. |

## Archived Specs

The [archive](archive/) owns retired IDs. The May 8, 2026 migration archived the implemented legacy designs feat-001 through feat-019, fix-001 through fix-003 and refactor-001 through refactor-017.
