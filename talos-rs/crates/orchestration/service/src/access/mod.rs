mod service;
mod types;

pub(crate) use service::CreateSessionRequest;
pub(crate) use service::ResourceAccessService;
pub use types::Actor;

/// Projects the shared authenticated identity into a node environment scope.
pub(crate) fn worker_environment_context(
    actor: &Actor,
) -> agent_protocol::WorkerEnvironmentContext {
    agent_protocol::WorkerEnvironmentContext {
        user_id: actor.user_id.clone(),
        username: actor.username.clone(),
        workspace_id: None,
    }
}
