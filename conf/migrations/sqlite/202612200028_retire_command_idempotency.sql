-- Worker owns Turn command admission, duplicate detection and command outcomes.
DROP TRIGGER sessions_cleanup_after_delete;
DROP TABLE agent_command_idempotency;
