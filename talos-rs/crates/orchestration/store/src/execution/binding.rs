//! Commit the Session binding and maintain its catalog scope at the journal boundary.
use super::{database_error, encode, SqliteExecutionStore};
use agent_protocol::AgentSessionContext;
use sqlx::{Sqlite, Transaction};
use talos_error::{ErrorCode, TalosError, TalosResult};

pub(super) async fn update_session_scope(
    tx: &mut Transaction<'_, Sqlite>,
    session_id: &str,
    context: Option<&agent_protocol::AgentContext>,
    event_activity: i64,
) -> TalosResult<()> {
    let binding_json: String =
        sqlx::query_scalar("SELECT binding_json FROM sessions WHERE session_key = ?")
            .bind(session_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(database_error)?;
    let existing = super::session_list::extract_stored_session_scope(&binding_json)?;
    let updated = match (existing, context) {
        (Some(mut prev), _) => {
            if event_activity <= prev.last_activity && context.is_none() {
                return Ok(());
            }
            prev.last_activity = prev.last_activity.max(event_activity);
            prev
        }
        (None, Some(ctx)) => super::session_list::StoredSessionScope {
            tree_identity: ctx.tree_identity.clone(),
            project_id: ctx.project_id.clone(),
            last_activity: event_activity,
        },
        (None, None) => return Ok(()),
    };
    sqlx::query("UPDATE sessions SET binding_json = json_set(json_remove(binding_json, '$._cleared_context'), '$._execution_scope', json(?)) WHERE session_key = ?")
        .bind(encode(&updated)?)
        .bind(session_id)
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
    Ok(())
}

pub(super) async fn bind_execution_session(
    tx: &mut Transaction<'_, Sqlite>,
    session: &AgentSessionContext,
) -> TalosResult<(u64, Option<String>)> {
    let result = sqlx::query(
        "INSERT INTO sessions(session_key, user_id, provider_kind, workspace_id, kind, binding_json)
         VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(session_key) DO UPDATE SET
             binding_json = excluded.binding_json,
             workspace_id = CASE WHEN sessions.settings IS NULL THEN excluded.workspace_id ELSE sessions.workspace_id END
         WHERE sessions.binding_json IS NULL
           AND COALESCE(sessions.workspace_user_id, sessions.user_id) = excluded.user_id
           AND sessions.provider_kind = excluded.provider_kind
           AND sessions.kind = excluded.kind
           AND (sessions.workspace_id=excluded.workspace_id OR NOT EXISTS
               (SELECT 1 FROM swarm_private_roots WHERE session_id=sessions.session_key))",
    )
    .bind(&session.session_id)
    .bind(&session.workspace.user_id)
    .bind(session.provider_kind.as_str())
    .bind(&session.workspace.workspace_id)
    .bind(session.session_kind.as_str())
    .bind(encode(session)?)
    .execute(&mut **tx)
    .await
    .map_err(database_error)?;
    if result.rows_affected() == 0 {
        let has_binding: Option<bool> = sqlx::query_scalar(
            "SELECT binding_json IS NOT NULL FROM sessions WHERE session_key = ?",
        )
        .bind(&session.session_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?;
        if has_binding == Some(false) {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Execution Session binding does not match the authorized scope.",
            ));
        }
    }
    SqliteExecutionStore::binding(tx, session).await
}
