# Durable memory capacity recovery

Tracks [#281](https://github.com/apilots/talos/issues/281). This extends the
[original Workspace Memory design](https://github.com/apilots/talos/blob/0eccd52d911603937bbfd7825f2780f4b224e854/spec/refactor-041-user-workspace-memory/design.md)
without changing memory ownership, prompt budgets, or tool permissions.

## Purpose and boundary

![Memory sources and uses](diagrams/ownership.svg)

`MEMORY.md` stores stable Agent operating points: collaboration preferences,
durable decisions and constraints, and relevant active context. Its bounded
prompt projection is separate from Dream Memory's dated, searchable records
of project progress, interactions, and evidence. Both follow the trusted user
and effective Workspace. This adds no project or contact partition, daily
maintenance job, overflow archive, UI confirmation, or model call.

## Capacity and ordering

![Retention order](diagrams/memory-budget.svg)

Existing limits remain 8,000 Unicode scalar values after canonical rendering
(including Markdown syntax) and 128 entries. The raw editor input check remains
independent. Apply the normal typed entry operation first; a stable-key update
replaces that key without creating a duplicate. Only a capacity failure starts
recovery. Try exact duplicate entries in canonical order first, retaining an
identical copy (same section, title and body); do not use the entry being
updated as evidence of a duplicate.

If that is insufficient, retire only completed `Task` entries in Active
Context with no next step or application guidance. Recognized terminal status
values are `done`, `completed` (case-insensitive), and `已完成`. Do not infer
obsolescence from age, summarize semantically using a model, or remove the
incoming key. Keep other preferences, constraints, decisions, uncertain work,
and all text outside the managed region. If no eligible combination fits,
report that the memory was not saved.

## Commit and recovery

![Single locked write](diagrams/recovery-flow.svg)

Explicit model updates and end-of-turn reflection already use the same Worker
writer. Its existing lock guards the latest snapshot, candidate validation and
one atomic file replacement. The typed memory document tries removals in
memory and stops at the first viable result. A rejected candidate writes
nothing. Whole-document replacement keeps its existing revision check and
permission policy; invalid source files are not repaired automatically.

## Acceptance

- Use canonical near-limit fixtures with Chinese and emoji. Verify that
  duplicate content is consolidated before completed work is retired, the
  incoming key survives, concurrent unrelated writes survive and unmanaged
  text and durable rules remain.
- When safe reclaim is insufficient, verify raw bytes and version are
  unchanged, including candidate removals. A valid draft that fits normally
  does not trigger recovery.
- Run offline Memory and Worker tests, including existing Dream Memory
  persistence and retrieval checks. No provider keys are needed.
