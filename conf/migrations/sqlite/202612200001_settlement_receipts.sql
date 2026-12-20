-- Keep legacy pending deliveries readable until their owner acknowledges them.
DROP INDEX worker_pending_settlements;
ALTER TABLE worker_event_projection ADD COLUMN settlement_kind TEXT
    CHECK (settlement_kind IN ('waitingForInput', 'finished'));
UPDATE worker_event_projection SET settlement_kind=json_extract(settlement_json,'$.type')
WHERE settlement_json IS NOT NULL AND settlement_json <> 'null';
ALTER TABLE worker_event_projection DROP COLUMN command_json;
CREATE INDEX worker_pending_settlements ON worker_event_projection(session_id, history_generation, worker_offset)
    WHERE settlement_kind IS NOT NULL AND settlement_applied_at IS NULL;

ALTER TABLE worker_event_projection ADD COLUMN usage_json TEXT;
ALTER TABLE worker_event_projection ADD COLUMN memory_usage_json TEXT;
ALTER TABLE worker_event_projection ADD COLUMN registration_warning TEXT;
UPDATE worker_event_projection
SET usage_json=json_extract(settlement_json,'$.metrics.usage'),
    memory_usage_json=coalesce(json_extract(settlement_json,'$.memory_usage'),json_extract(settlement_json,'$.memoryUsage')),
    registration_warning=coalesce(settlement_json -> '$.missing_registration',settlement_json -> '$.missingRegistration')
WHERE settlement_kind IS NOT NULL AND settlement_applied_at IS NULL;
-- Only pre-cutover waiting receipts may have fingerprints of a private continuation.
UPDATE worker_event_projection SET settlement_json=NULL
WHERE settlement_kind IS NULL OR settlement_kind <> 'waitingForInput';
