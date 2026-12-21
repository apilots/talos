-- Startup upgrades persist current-host pauses in execution-host configuration first.
-- Scheduler definitions, authorization and live lifecycle remain with their owner.
DROP TABLE automation_native_job_controls;
