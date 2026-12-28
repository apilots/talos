---
name: artifacts
description: Publish requested deliverables to a Talos Session or retrieve saved files with the Talos CLI.
---

Use the local Talos CLI. Never look up credentials, change the Gateway or guess a Session ID.

Publish only a final file the user wants delivered. Leave ordinary repository edits, drafts, intermediate files and local demos in place. Selecting this Skill alone is not a request to upload anything.

For delivery use the host's current Session command below. Replace only the example file path. Use one command per file and publish before temporary files are cleaned up. Ignore commands from earlier Turns or parent Sessions. If the current command is unavailable, keep the file local and say where it is.

A successful publish saves the file immediately. Report the returned File ID and revision. If the result is uncertain, keep the original and retry the same file and target with the same `--request-id`. If a sandbox blocks the command, use only the normal one-command approval flow when available. Never weaken the sandbox or switch identities.

With a user login, use `talos artifacts list --json` to find saved files and `talos files download FILE_ID --output ./filename` to retrieve a copy. The shared Server credential supports publication and retries only.
