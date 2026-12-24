//! Authorize embedded file access against the persisted Session.
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::{SessionBinding, SessionStore};

pub(crate) async fn authorize_local_session(
    sessions: &dyn SessionStore,
    context: &agent_protocol::AgentSessionContext,
) -> TalosResult<SessionBinding> {
    let session_id = &context.session_id;
    let session = sessions
        .get_session_record(session_id)
        .await?
        .ok_or_else(|| TalosError::new(ErrorCode::SessionNotFound, "Session was not found"))?;
    let namespace = sessions
        .get_workspace_user_id(session_id)
        .await?
        .unwrap_or_else(|| session.user_id.clone());
    if context.provider_kind != session.provider_kind
        || context.bound_agent_id != session.bound_agent_id
        || context.workspace.user_id != namespace
        || context.workspace.workspace_id != session.workspace_id
    {
        return Err(denied());
    }
    Ok(session)
}
fn denied() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "Resource request does not belong to the authorized Session",
    )
}

#[cfg(test)]
#[path = "agent_resource_tests.rs"]
pub(crate) mod tests;
