-- Execution Workers own Session checkout bindings; product metadata has no copy.
ALTER TABLE sessions DROP COLUMN worktree_binding_json;
