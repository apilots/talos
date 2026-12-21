-- Source rows have been staged as owner-scoped, acknowledged Worker handoffs.
DROP TRIGGER IF EXISTS profile_messages_clear;
DROP TRIGGER IF EXISTS protect_pending_session_binding;
DROP TABLE profile_message_usage;
DROP TABLE profile_turn_usage;
DROP TABLE settlement_receipts;
ALTER TABLE sessions DROP COLUMN history_generation;
ALTER TABLE sessions DROP COLUMN fork_copied_through;
ALTER TABLE sessions DROP COLUMN delivered_offset;
