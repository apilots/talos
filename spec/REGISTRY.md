# Spec Registry

This file owns spec ID allocation. Update it in the same change that creates, archives, or reserves a spec directory.

## Next IDs

| Type | Next ID |
| --- | ---: |
| `feat` | 064 |
| `fix` | 014 |
| `refactor` | 049 |
| `docs` | 001 |

## Active Specs

| ID | Directory | Status |
| --- | --- | --- |
| feat-065 | [Third-party Agent Harnesses through ACP](feat-065-acp-harness/design.md) | draft |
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
| feat-044 | [Talos integration](feat-044-talos-sync/design.md); [independent Sync](https://github.com/apilots/talos-sync/blob/2009733813c9a5416a8b1530580809af1385ec75/spec/feat-044-talos-sync/design.md) | retired — [acceptance](feat-044-talos-sync/verification-account-sdk.md) |

## Reserved IDs

| ID | Owner | Reason |
| --- | --- | --- |
| refactor-045 | Existing independent design branch | Allocated outside main; do not reuse. |
| fix-010 | `docs/worker-memory-ownership` | Separate unmerged Memory/Dream parsing and retry proposal; do not reuse its allocated ID. |

## Archived Specs

Superseded and completed specs are consolidated under `archive/2026/`. Archived documents are historical snapshots and are not active implementation entrypoints.

| ID | Directory | Status |
| --- | --- | --- |
| feat-001 | `archive/2026/feat-001-admin-model-management` | archived |
| feat-002 | `archive/2026/feat-002-desktop-webui-full-parity-v1` | archived |
| feat-003 | `archive/2026/feat-003-memory-llm-tree-search` | archived |
| feat-004 | `archive/2026/feat-004-multi-agent-a2a-llm-agent` | archived |
| feat-005 | `archive/2026/feat-005-planner-selector` | archived |
| feat-006 | `archive/2026/feat-006-prompt-tools-improvement` | archived |
| feat-007 | `archive/2026/feat-007-server-auth-user-access` | archived |
| feat-008 | `archive/2026/feat-008-streaming-interleaved-execution` | archived |
| feat-009 | `archive/2026/feat-009-streaming-interleaved-execution-part1` | archived |
| feat-010 | `archive/2026/feat-010-streaming-interleaved-execution-part2` | archived |
| feat-011 | `archive/2026/feat-011-streaming-interleaved-execution-part3` | archived |
| feat-012 | `archive/2026/feat-012-talos-intelligence-prompt-memory-bootstrap` | archived |
| feat-013 | `archive/2026/feat-013-ts-sdk` | archived |
| feat-014 | `archive/2026/feat-014-tui-improvement` | archived |
| feat-015 | `archive/2026/feat-015-tui-session-input-and-session-title` | archived |
| feat-016 | `archive/2026/feat-016-tui-visual-tooling-refinement` | archived |
| feat-017 | `archive/2026/feat-017-web-ui-design` | archived |
| feat-018 | `archive/2026/feat-018-web-ui-phase2-server-shared-api` | archived |
| feat-019 | `archive/2026/feat-019-web-ui-project-page` | archived |
| feat-020 | `archive/2026/feat-020-cloud-auth-metrics` | archived |
| feat-021 | `archive/2026/feat-021-user-scoped-agent-workspace` | archived |
| feat-022 | `archive/2026/feat-022-release-cloud-production-readiness` | archived |
| feat-023 | `archive/2026/feat-023-unified-cloud-login-adapter` | archived |
| feat-024 | `archive/2026/feat-024-project-directory-picker` | archived |
| feat-026 | `archive/2026/feat-026-talos-skills-system` | archived |
| feat-027 | `archive/2026/feat-027-plugin-marketplace-skill-install` | archived |
| feat-028 | `archive/2026/feat-028-talos-mcp-system` | archived |
| feat-029 | `archive/2026/feat-029-server-container-release` | archived |
| feat-030 | `archive/2026/feat-030-tui-tool-call-rendering` | archived |
| feat-031 | `archive/2026/feat-031-profile-usage-statistics` | archived |
| feat-032 | `archive/2026/feat-032-session-subagent` | archived |
| feat-033 | `archive/2026/feat-033-user-file-storage-model-input` | archived |
| feat-034 | `archive/2026/feat-034-web-search-settings` | archived |
| feat-035 | `archive/2026/feat-035-mcp-server-management-reliability` | archived |
| feat-036 | `archive/2026/feat-036-unified-tool-sandbox` | archived |
| feat-037 | `archive/2026/feat-037-tool-permission-user-interaction` | archived |
| feat-038 | `archive/2026/feat-038-queued-user-messages-active-turn-steering` | archived |
| feat-039 | `archive/2026/feat-039-tui-release-installer` | archived |
| feat-040 | `archive/2026/feat-040-web-light-theme-chat-presentation` | archived |
| feat-041 | `archive/2026/feat-041-agent-inner-model` | archived |
| fix-001 | `archive/2026/fix-001-http-sse-tool-reliability-and-prompt-continuity` | archived |
| fix-002 | `archive/2026/fix-002-tool-stream-ux-stabilization` | archived |
| fix-003 | `archive/2026/fix-003-plan-react-local-arch-analysis-remediation` | archived |
| fix-004 | `archive/2026/fix-004-bash-runtime-lifecycle` | archived |
| fix-005 | `archive/2026/fix-005-context-compaction-event-presentation` | archived |
| fix-006 | `archive/2026/fix-006-turn-task-lifecycle-control` | archived |
| refactor-001 | `archive/2026/refactor-001-arch-review-remediation-plan` | archived |
| refactor-002 | `archive/2026/refactor-002-context-window-threshold-compaction-governance` | archived |
| refactor-003 | `archive/2026/refactor-003-desktop-appserver-shared-application-service` | archived |
| refactor-004 | `archive/2026/refactor-004-desktop-webui-shared-runtime-implementation` | archived |
| refactor-005 | `archive/2026/refactor-005-governance-protocol-collaboration` | archived |
| refactor-006 | `archive/2026/refactor-006-http-sse-session-event-replay` | archived |
| refactor-007 | `archive/2026/refactor-007-plan-react-detailed-design` | archived |
| refactor-008 | `archive/2026/refactor-008-project-root-workspace-semantics` | archived |
| refactor-009 | `archive/2026/refactor-009-prompt-builder-claude-code-alignment` | archived |
| refactor-010 | `archive/2026/refactor-010-prompt-cache-boundary-and-context-window-governance` | archived |
| refactor-011 | `archive/2026/refactor-011-rust-large-file-split-plan` | archived |
| refactor-012 | `archive/2026/refactor-012-session-history-canonicalization-and-tui-replay` | archived |
| refactor-013 | `archive/2026/refactor-013-tui-model-driven-transcript` | archived |
| refactor-014 | `archive/2026/refactor-014-tui-module-split-plan` | archived |
| refactor-015 | `archive/2026/refactor-015-unified-access-control-model` | archived |
| refactor-016 | `archive/2026/refactor-016-unified-server-quiesce-and-shutdown` | archived |
| refactor-017 | `archive/2026/refactor-017-web-ui-frontend-arch` | archived |
| refactor-018 | `archive/2026/refactor-018-runtime-env-bootstrap` | archived |
| refactor-019 | `archive/2026/refactor-019-message-timeline-model` | archived |
| refactor-020 | `archive/2026/refactor-020-application-timeline-recovery-stream` | archived |
| refactor-021 | `archive/2026/refactor-021-kernel-stream-phase-ownership` | archived |
| refactor-022 | `archive/2026/refactor-022-provider-neutral-agent-stream` | archived |
| refactor-023 | `archive/2026/refactor-023-agent-kernel-simplification` | archived |
| refactor-024 | `archive/2026/refactor-024-agent-kernel-final-answer-simplification` | archived |
| refactor-025 | `archive/2026/refactor-025-talos-tool-capability-alignment` | archived |
| refactor-026 | `archive/2026/refactor-026-provider-protocol-abstraction` | archived |
| refactor-027 | `archive/2026/refactor-027-core-api-object-boundary` | archived |
| refactor-028 | `archive/2026/refactor-028-orchestration-store-service-layout` | archived |
| refactor-029 | `archive/2026/refactor-029-plugin-install-state-layout` | archived |
| refactor-030 | `archive/2026/refactor-030-tui-embedded-sdk-transport` | archived |
| refactor-031 | `archive/2026/refactor-031-api-concept-alignment` | archived |
| refactor-032 | `archive/2026/refactor-032-agent-harness-api` | archived |
| refactor-033 | `archive/2026/refactor-033-agent-framework-api-standardization` | archived |
| refactor-034 | `archive/2026/refactor-034-model-driven-agent-loop` | archived |
| refactor-035 | `archive/2026/refactor-035-tui-render-runtime` | archived |
| refactor-036 | `archive/2026/refactor-036-provider-reasoning-selection` | archived |
| refactor-037 | `archive/2026/refactor-037-web-desktop-timeline-render-runtime` | archived |
| refactor-038 | `archive/2026/refactor-038-llm-model-selection` | archived |
| refactor-039 | `archive/2026/refactor-039-memory-storage-retrieval` | archived |
| refactor-040 | `archive/2026/refactor-040-agent-provider-api-standardization` | archived |
| refactor-041 | `archive/2026/refactor-041-user-workspace-memory` | archived |
| refactor-042 | `archive/2026/refactor-042-dream-memory-okf` | archived |
| refactor-043 | `archive/2026/refactor-043-workspace-agent-session-isolation` | archived |
| refactor-044 | `archive/2026/refactor-044-unified-error-contract` | archived |
