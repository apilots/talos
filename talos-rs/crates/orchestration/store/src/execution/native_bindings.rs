use agent_protocol::AgentSessionContext;
use sqlx::{Sqlite, Transaction};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::AgentProviderKind;

use super::{database_error, SqliteExecutionStore};

/// Clean up durable native Session bindings during session clear (`retire = false`) or retire (`retire = true`).
pub(super) async fn delete_bindings_on_reset(
    tx: &mut Transaction<'_, Sqlite>,
    session: &AgentSessionContext,
    retire: bool,
) -> TalosResult<()> {
    if retire {
        sqlx::query(
            "DELETE FROM native_session_bindings
             WHERE session_id = ? OR session_id IN (SELECT session_id FROM child_sessions WHERE root_id = ?)",
        )
        .bind(&session.session_id)
        .bind(&session.session_id)
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
    } else {
        sqlx::query(
            "DELETE FROM native_session_bindings
             WHERE session_id = ? AND provider_kind = ? AND workspace_id = ?
               AND user_id = ? AND bound_agent_id = ?",
        )
        .bind(&session.session_id)
        .bind(session.provider_kind.as_str())
        .bind(&session.workspace.workspace_id)
        .bind(&session.workspace.user_id)
        .bind(session.bound_agent_id.as_deref().unwrap_or(""))
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
    }
    Ok(())
}

/// Scope key identifying a durable native Session binding row in SQLite.
#[derive(Clone, Copy, Debug)]
pub struct NativeBindingKey<'a> {
    pub provider_id: &'a str,
    pub provider_kind: AgentProviderKind,
    pub workspace_id: &'a str,
    pub user_id: &'a str,
    pub bound_agent_id: Option<&'a str>,
    pub session_id: &'a str,
}

impl SqliteExecutionStore {
    /// Load one durable native Session binding scoped to Provider, owner, Workspace, Agent and Session.
    pub async fn load_native_binding(
        &self,
        key: NativeBindingKey<'_>,
    ) -> TalosResult<Option<String>> {
        sqlx::query_scalar(
            "SELECT binding_json FROM native_session_bindings
             WHERE provider_id = ? AND provider_kind = ? AND workspace_id = ?
               AND user_id = ? AND bound_agent_id = ? AND session_id = ?",
        )
        .bind(key.provider_id)
        .bind(key.provider_kind.as_str())
        .bind(key.workspace_id)
        .bind(key.user_id)
        .bind(key.bound_agent_id.unwrap_or(""))
        .bind(key.session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)
    }

    /// Upsert one durable native Session binding atomically.
    pub async fn save_native_binding(
        &self,
        key: NativeBindingKey<'_>,
        binding_json: &str,
    ) -> TalosResult<()> {
        let result = sqlx::query(
            "INSERT INTO native_session_bindings(
                 provider_id, provider_kind, workspace_id, user_id, bound_agent_id, session_id, binding_json, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, unixepoch())
             ON CONFLICT(provider_id, provider_kind, workspace_id, user_id, bound_agent_id, session_id)
             DO UPDATE SET binding_json = excluded.binding_json, updated_at = excluded.updated_at
             WHERE COALESCE(json_extract(native_session_bindings.binding_json, '$.revision'),0)
                 = COALESCE(json_extract(excluded.binding_json, '$.revision'),0)
             AND json_extract(native_session_bindings.binding_json,'$.moving_to') IS NULL",
        )
        .bind(key.provider_id)
        .bind(key.provider_kind.as_str())
        .bind(key.workspace_id)
        .bind(key.user_id)
        .bind(key.bound_agent_id.unwrap_or(""))
        .bind(key.session_id)
        .bind(binding_json)
        .execute(&self.pool)
        .await
        .map_err(database_error)?;
        if result.rows_affected() != 1 {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "The native Session moved. Reload its binding.",
            ));
        }
        Ok(())
    }

    /// Atomically insert a new native Session binding, failing with Conflict if one already exists.
    pub async fn create_native_binding(
        &self,
        key: NativeBindingKey<'_>,
        binding_json: &str,
    ) -> TalosResult<()> {
        sqlx::query(
            "INSERT INTO native_session_bindings(
                 provider_id, provider_kind, workspace_id, user_id, bound_agent_id, session_id, binding_json, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, unixepoch())",
        )
        .bind(key.provider_id)
        .bind(key.provider_kind.as_str())
        .bind(key.workspace_id)
        .bind(key.user_id)
        .bind(key.bound_agent_id.unwrap_or(""))
        .bind(key.session_id)
        .bind(binding_json)
        .execute(&self.pool)
        .await
        .map_err(|error| {
            if let sqlx::Error::Database(db_err) = &error {
                if db_err.is_unique_violation() {
                    return TalosError::new(
                        ErrorCode::Conflict,
                        "Native Session binding already exists",
                    );
                }
            }
            database_error(error)
        })?;
        Ok(())
    }

    /// Delete one durable native Session binding for the exact scope.
    pub async fn delete_native_binding(&self, key: NativeBindingKey<'_>) -> TalosResult<()> {
        sqlx::query(
            "DELETE FROM native_session_bindings
             WHERE provider_id = ? AND provider_kind = ? AND workspace_id = ?
               AND user_id = ? AND bound_agent_id = ? AND session_id = ?",
        )
        .bind(key.provider_id)
        .bind(key.provider_kind.as_str())
        .bind(key.workspace_id)
        .bind(key.user_id)
        .bind(key.bound_agent_id.unwrap_or(""))
        .bind(key.session_id)
        .execute(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(())
    }
}
