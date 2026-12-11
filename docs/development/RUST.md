# Rust implementation conventions

Use the [workspace lints](../../talos-rs/Cargo.toml) and
[scoped validation](DEVELOPMENT.md#scoped-validation).

## Code and API shape

- Use `talos-*` crate names and explicit public exports. Keep test-only APIs private.
- Prefer captured format arguments, collapsed conditions and method references
  where clear. Use exhaustive matches for domain enums.
- Prefer named methods, enums or newtypes when a positional bool or `Option`
  would be ambiguous. For fixed signatures, use a short argument comment.
- Use native async trait signatures with explicit `Send` futures at shared
  boundaries. Prefer `#[tracing::instrument]` at the function owner and check
  delegated code for an existing span.
- Extract a single-use helper when it names a concept or simplifies the caller.

## Test organization

Use sibling `*_tests.rs` files with `#[path = "..._tests.rs"] mod tests;`. Prefer
complete-object equality and `pretty_assertions::assert_eq`. Resolve test
executables through the supported build environment for relocatable archives.
