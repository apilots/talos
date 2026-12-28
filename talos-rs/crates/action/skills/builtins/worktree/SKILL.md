---
name: worktree
description: Inspect and switch the current Talos Session's Git worktree through the local Talos CLI.
---

Use only when the user asks to manage a worktree (工作树) or the Session's checkout. Use the current Talos ID below for S, never an earlier or native ID. Never substitute git worktree, cd, a shell script or provider tools for Talos placement.

Before choosing a switch command, check for remaining work.
- Switch only → use `--defer`.
- Switch and then do anything else (e.g. 切换后继续修复、创建文件) → ALWAYS use both `--defer --continue` in the same command. Example: `talos worktree bind --session S --checkout /absolute/path --defer --continue`. Without --continue the task stops after switching.

- Inspect with `talos worktree list --session S` or `talos worktree status --session S`. Report the actual branch and full path. Ask if the destination is ambiguous.
- Create and bind with `talos worktree create --session S --name short-task --base main --defer`. Infer a short English slug. Omit --base unless requested. Replace the old binding in one step.
- Switch with `talos worktree bind --session S --checkout /absolute/path --defer`. Return to the original directory with `talos worktree unbind --session S --defer`. Both preserve files.
- Run the command alone, with shell login disabled (login=false) so the managed Talos CLI stays on PATH. On pending report the pending switch and END THIS TURN immediately. Never edit or poll in this Turn. Continue only after Talos confirms the new directory.
- For explicit removal of an already released checkout use `talos worktree remove --session S --checkout /absolute/path --merged-into refs/heads/main` with the user's actual integration ref. Wait for owner approval. Never force removal or delete a branch.

On failure stop and report the error. Use normal single-command approval if available. Never change credentials, endpoint or sandbox settings.
