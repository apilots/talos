# Worker Turn JSONL and Session Fork

## Scope

The Worker owns Turn facts and recovery. The product Store retains its
existing history projection. Existing history queries, pagination, Timeline
subscriptions, Prompt construction and Worktree behavior use their existing
entry points. The Fork action belongs to a terminal Turn in a standard Session.
The diagnostic Capture and Provider Context formats stay at their released
contracts.

## Records and indexes

A Session generation uses one physical JSONL file under the Worker execution
directory. Each line is a complete typed Agent event. The persistence layer
uses ordinary JSON encoding. File positions stay private to the Store.

SQLite retains the existing Session and Turn lifecycle fields, event sequence
and settlement metadata. Each event carries its physical byte offset and length.
Typed scalar indexes support message ordering, title eligibility, and the Tool
invocation and result lookups already used by Worker history. SQLite does not
keep event body projections or message previews. The Session's committed log end
is the next append position. The checkpoint retains the current sequence and
metrics, and recovery uses the same event reducer as live execution. A released
checkpoint whose event stream may lack its initial facts can supply one JSONL
baseline snapshot indexed by the checkpoint record. Recovery reads subsequent
facts in bounded pages.

Optional Capture, Provider continuation references, and the admitted command
keep their existing owners and privacy. The current run uses its in-memory
messages. Its Prompt never gains a new file reference or decoding step.

## Publication and recovery

The existing execution writer groups ordered events into batches. The Store
serializes each selected event once for the log, then appends and synchronizes the
batch before opening the SQLite transaction that publishes its event and
checkpoint indexes. Canonical progress is committed during execution, including
when a Turn runs for hours. Published progress keeps its existing delivery
cadence and can be flushed sooner than a three-second observation interval.

All file/index operations for a Session share a Session-local gate. Reads use
indexed ranges within the committed generation. The next append truncates bytes
past the committed end left by an unsuccessful publication. An unexpectedly
short retained file is an error. Completion and waiting use the same durability
boundary as progress.

Timeline subscriptions and replay refresh committed Worker facts and validate
active execution state without awaiting product settlement writes. The existing
live completion task and host maintenance tick apply retained settlement receipts,
including after restart. Receipt completion still follows successful product
effects, so reading history neither drops pending effects nor repeats accounting.

Clear and retire commit their generation and metadata changes before removing
the retired file. The pending generation is retained until removal succeeds.
Worker recovery can finish interrupted reclamation. A child's storage never
keeps a source generation alive.

## Fork

The product authenticates the request and derives a stable child Session ID
from the caller, source and request ID. The Worker freezes the selected terminal
boundary and streams its committed records into a temporary child log. It
rebinds the Session identity, preserves scoped Turn and message identities,
synchronizes the output, and installs the child's complete log. The existing
Worker tables publish the child and its indexes in one transaction. The
Worker returns the child's copied event cutoff.

The product materializes the child through its existing event projection and
records historical settlements as already applied. Fork neither runs the
model nor accounts for old model usage a second time. The child can continue
after the source is cleared or deleted. A retry returns the same child and
finishes projection only through the original cutoff. Workspace authorization
is preserved. If the Worker has copied the prefix but the product has not
published the child, a retry needs an accessible source Session. A permanently
deleted source cannot authorize that unfinished product publication. Linked checkout ownership and optional diagnostic Capture are
outside the copied conversation history.

## Upgrade

Before opening a released execution Store, the Upgrade module holds the
existing Worker namespace lock, validates the old migration ledger, and writes
the retained facts and checkpoint baselines to JSONL. One new Worker migration
publishes their offsets, keeps the existing cursor/sequence identities, and
removes the old body columns. Upgrade keeps staging tables on its dedicated
SQLite connection and discards them when the migration finishes or the
connection closes. Migrations 0001 through 0007 remain byte-for-byte intact.
If conversion is interrupted, the old columns still own the data and Upgrade
can regenerate the staged log. The Store initializes a fresh database and
otherwise opens the published schema. A database with a legacy migration
ledger must go through Upgrade first. Full Worker database restoration from
JSONL is outside this contract.
