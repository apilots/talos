DROP TRIGGER IF EXISTS protect_pending_session;
DROP TRIGGER IF EXISTS protect_pending_session_binding;
DROP TRIGGER IF EXISTS protect_pending_project;
DROP TRIGGER IF EXISTS protect_pending_project_binding;
DROP TRIGGER IF EXISTS protect_pending_agent;
DROP TRIGGER IF EXISTS retire_pending_agents;
DROP TRIGGER IF EXISTS retire_updated_pending_agents;
DROP TABLE IF EXISTS pending_handoffs;
