-- Only product requests are replayable. Leave Turn-scoped tool and switch receipts intact.
UPDATE worktree_operations
SET request_json = json_remove(request_json, '$.caller', '$.command.deleteBranch')
WHERE turn_id = operation_id
  AND json_type(request_json, '$.caller') = 'null'
  AND json_type(request_json, '$.command') = 'object'
  AND coalesce(json_type(request_json, '$.command.deleteBranch'), 'false') = 'false';

PRAGMA user_version = 6;
