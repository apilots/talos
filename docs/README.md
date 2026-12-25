# Talos documentation

[Chinese](README_zh.md)

Use this index to find the contract for the area you are changing. The
[spec registry](../spec/REGISTRY.md) indexes change-specific designs.

## Architecture

- [System architecture](architecture/ARCHITECTURE.md): system boundaries and the overall architecture
- [Domain model](architecture/DOMAIN_MODEL.md): identity, Workspace scope, binding, and lifecycle vocabulary
- [Runtime architecture](architecture/RUNTIME_ARCHITECTURE.md): session, turn, agent, subagent, and tool execution
- [Memory architecture](architecture/MEMORY_ARCHITECTURE.md): source documents, projections, reflection, and context limits
- [Client architecture](architecture/CLIENT_ARCHITECTURE.md): Web, Desktop, TUI, SDK, and gateway boundaries
- [Error handling](development/DEVELOPMENT.md#error-handling): public error projection and reporting ownership

## Reference

- [Plugin CLI](reference/PLUGIN_CLI.md) covers Skill and MCP installation, local packages, and Marketplace sources.
- [Local Agent benchmarks](reference/BENCHMARKS.md) covers running suites, selecting a model, and reading results.
- [Deployment](../deploy/README.md): Computer ownership, transport, and upgrade boundaries
- [Project structure](reference/PROJECT_STRUCTURE.md): current repository layout
- [Rust workspace modules](reference/RUST_MODULES.md): current Rust workspace inventory

## Development

- [Development workflow](development/DEVELOPMENT.md): tools, checks, tests, and generated artifacts
- [Rust conventions](development/RUST.md): implementation and test organization
- [API conventions](development/API.md): public DTOs, wire rules, and compatibility review
- [Release workflow](development/RELEASE.md): version validation, tagging, and release automation
- [Postmortem registry](postmortem/README.md): numbered regression postmortems and PR path-matching rules

## Documentation rules

Maintain contracts in English and use the `_zh.md` suffix for Chinese reading
guides. Keep component instructions with the component. Verify current claims
against the owning type, manifest or command. Label proposed capabilities in
diagrams. See [Plans and durable evidence](development/DEVELOPMENT.md#plans-and-durable-evidence)
for design records and local verification.
