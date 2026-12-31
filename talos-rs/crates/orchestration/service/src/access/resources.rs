//! Authorize embedded file access against the persisted Session.
use crate::file::{FileService, InvocationFiles};
use crate::turns::SessionResources;
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::{SessionBinding, SessionStore, SqliteSessionStore};

/// Bind both file capabilities to the persisted owner before exposing either one.
pub fn local_session_resources(
    sessions: Arc<SqliteSessionStore>,
    files: Arc<FileService>,
) -> impl Fn(
    agent_protocol::AgentSessionContext,
) -> talos_agent::AgentFuture<'static, TalosResult<SessionResources>>
       + Send
       + Sync {
    move |context| {
        let sessions = sessions.clone();
        let files = files.clone();
        Box::pin(async move {
            let record = authorize_local_session(sessions.as_ref(), &context).await?;
            let files = InvocationFiles::for_session(files, record.user_id.clone());
            Ok(SessionResources {
                attachment_reader: files.clone(),
                tool_image_store: files,
                session_owner: (record.id == context.session_id
                    && record.tree_root_session_id.is_none())
                .then_some(record.user_id),
            })
        })
    }
}

async fn authorize_local_session(
    sessions: &SqliteSessionStore,
    context: &agent_protocol::AgentSessionContext,
) -> TalosResult<SessionBinding> {
    let session_id = &context.session_id;
    let session = match sessions.get_session_record(session_id).await? {
        Some(session) => session,
        None if context.definition.is_none() && context.bound_agent_id.is_none() => sessions
            .swarm_resource_source(session_id)
            .await?
            .ok_or_else(|| TalosError::new(ErrorCode::SessionNotFound, "Session was not found"))?,
        None => return Err(denied()),
    };
    let namespace = sessions
        .get_workspace_user_id(&session.id)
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
