-- Retire empty legacy identity, account and synchronization tables in the
-- Store migration transaction. Populated account and consent tables remain
-- available for recovery, and are no longer written by the runtime.
SELECT 1;
