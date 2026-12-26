mod resources;
mod service;
mod types;

pub use resources::local_session_resources;

pub(crate) use service::ResourceAccessService;
pub use types::Actor;

/// Projects the shared authenticated identity into a local environment scope.
pub(crate) fn environment_context(actor: &Actor) -> agent_protocol::EnvironmentContext {
    agent_protocol::EnvironmentContext {
        user_id: actor.user_id.clone(),
        username: actor.username.clone(),
        workspace_id: None,
    }
}
