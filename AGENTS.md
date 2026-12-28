# Talos repository guidance

Read [lessons from merged work](LESSONS.md) before starting a change.

- Ask the maintainer when product intent, security boundaries or acceptance criteria are ambiguous.
- Obtain explicit authorization before merging, publishing or deploying.
- An explicit request to run tests or release acceptance authorizes use of the project's configured test credentials only as needed for those checks. Respect any narrower limits the user sets. Ask before using credentials outside that scope, and keep secrets out of logs and reports.
- Keep tests, lint and Git hooks enabled throughout validation.
- Prefer extending existing tests that cover the same scenario. Reuse or extend existing fixtures and setup helpers to avoid duplicating test cases or fixture setup.
- Run Rust tests with `just test -p <package>` (Nextest). Run frontend repository checks with `pnpm --dir talos-app check:repo`.
- For each new development task, run `git fetch origin main`, create a worktree from `origin/main` under the configured worktree root, keep temporary files there, and remove the worktree and task branch after the PR merges.

## Read when relevant

- [Development guide](docs/development/DEVELOPMENT.md) covers workflow, error handling, generated artifacts and pre-PR review.
- [Rust conventions](docs/development/RUST.md) and [API conventions](docs/development/API.md) cover implementation and wire contracts.
- [Architecture index](docs/README.md) covers runtime, clients and ownership boundaries.
- [Spec registry](spec/REGISTRY.md) covers change designs and ID allocation.

## Rules and enforcement

| Rule | Enforced by |
| --- | --- |
| Model provider adapters send through `ModelHttpRequest::send_accepted`; retries, transport errors and HTTP rejections are owned by `talos_llm_provider::http`. | `send` and `ModelHttpResponse::status` are private, so adapters cannot call the raw send method or inspect the raw response status. |
