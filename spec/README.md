# Talos spec organization

Start with a scoped spec for changes to product behavior, architecture,
configuration, wire contracts or cross-client behavior. Read the owning design
before changing behavior and record any missing technical decision there.

## Directory model

| Prefix | Use |
| --- | --- |
| `feat-` | New capability or user-visible behavior |
| `fix-` | Bug fix with root cause, reproduction and verification |
| `refactor-` | Structural or ownership change |
| `docs-` | Documentation or process change |

Use the [registry](REGISTRY.md) to allocate IDs. The
[registry checker](../scripts/check_spec_registry.py) computes the next ID,
validates active directories and protects reserved and retired allocations.

## Spec contents

Keep a primary `design.md` with status, problem, scope, decisions, affected
boundaries, verification strategy and unresolved risks. Keep task staging and
run results with [local evidence](../docs/development/DEVELOPMENT.md#plans-and-durable-evidence).

## Lifecycle

Use `draft`, `active`, `implemented`, `verified` and `archived` to record
progress. Archive completed or abandoned designs under `archive/<year>/` with
their original IDs and verification outcome. Track remaining work separately.
Reference the old design from a new spec when changing an archived decision.
