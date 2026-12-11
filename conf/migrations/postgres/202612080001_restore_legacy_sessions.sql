UPDATE sessions
SET execution_architecture = 'worker'
WHERE execution_architecture = 'legacy_read_only';
