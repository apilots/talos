//! Worker-local Session discovery over persisted execution scope metadata.
use agent_protocol::AgentSessionContext;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::SessionTreeIdentity;

use super::{database_error, decode, WorkerExecutionStore};

const SESSION_SCOPE_FIELD: &str = "_execution_scope";
const MAX_LIST_LIMIT: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct StoredSessionScope {
    pub tree_identity: SessionTreeIdentity,
    pub project_id: Option<String>,
    pub last_activity: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSessionScope {
    pub user_id: String,
    pub workspace_id: String,
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSessionPageCursor {
    pub last_activity: i64,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSessionListQuery {
    pub scope: WorkerSessionScope,
    pub after: Option<WorkerSessionPageCursor>,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerPrimarySessionEntry {
    pub session_id: String,
    pub has_active_turn: bool,
    pub last_activity: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerPrimarySessionPage {
    pub entries: Vec<WorkerPrimarySessionEntry>,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerCallerSessionInfo {
    pub binding: AgentSessionContext,
    pub generation: u64,
    pub retired: bool,
    pub active_turn_id: Option<String>,
    pub scope_known: bool,
    pub tree_identity: Option<SessionTreeIdentity>,
    pub project_id: Option<String>,
}

pub(crate) fn extract_stored_session_scope(
    binding_json: &str,
) -> TalosResult<Option<StoredSessionScope>> {
    let value: serde_json::Value = decode(binding_json)?;
    let Some(scope) = value.get(SESSION_SCOPE_FIELD) else {
        return Ok(None);
    };
    if scope.get("project_id").is_none() {
        return Ok(None);
    }
    serde_json::from_value(scope.clone())
        .map(Some)
        .map_err(|error| {
            TalosError::internal_with_source("Decode Worker execution session scope.", error)
        })
}

pub(crate) fn attach_stored_session_scope(
    session: &AgentSessionContext,
    scope: Option<&StoredSessionScope>,
) -> TalosResult<String> {
    let mut value = serde_json::to_value(session).map_err(|error| {
        TalosError::internal_with_source("Encode Worker execution session binding.", error)
    })?;
    if let Some(scope) = scope {
        if let Some(object) = value.as_object_mut() {
            object.insert(
                SESSION_SCOPE_FIELD.to_string(),
                serde_json::to_value(scope).map_err(|error| {
                    TalosError::internal_with_source(
                        "Encode Worker execution session scope.",
                        error,
                    )
                })?,
            );
        }
    }
    serde_json::to_string(&value).map_err(|error| {
        TalosError::internal_with_source("Serialize Worker execution session binding.", error)
    })
}

impl WorkerExecutionStore {
    pub async fn caller_session_info(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<WorkerCallerSessionInfo>> {
        if session_id.trim().is_empty() {
            return Ok(None);
        }
        let row: Option<(String, i64, i64, Option<String>)> = sqlx::query_as(
            "SELECT binding_json, generation, retired, active_turn_id FROM sessions WHERE session_id = ?",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let Some((binding_json, generation, retired, active_turn_id)) = row else {
            return Ok(None);
        };
        let binding: AgentSessionContext = decode(&binding_json)?;
        let metadata =
            resolve_session_scope(&self.pool, session_id, &binding_json, generation, None).await?;
        let (scope_known, tree_identity, project_id) = match metadata {
            Some(scope) => (true, Some(scope.tree_identity), scope.project_id),
            None => (false, None, None),
        };
        Ok(Some(WorkerCallerSessionInfo {
            binding,
            generation: generation as u64,
            retired: retired != 0,
            active_turn_id,
            scope_known,
            tree_identity,
            project_id,
        }))
    }

    pub async fn list_primary_sessions(
        &self,
        query: &WorkerSessionListQuery,
    ) -> TalosResult<WorkerPrimarySessionPage> {
        if query.scope.user_id.trim().is_empty()
            || query.scope.workspace_id.trim().is_empty()
            || query
                .scope
                .project_id
                .as_deref()
                .is_some_and(|id| id.trim().is_empty())
        {
            return Err(TalosError::authorization_denied());
        }
        if let Some(after) = &query.after {
            if after.session_id.trim().is_empty() {
                return Err(TalosError::new(
                    ErrorCode::InvalidCursor,
                    "Worker session list cursor is invalid.",
                ));
            }
        }
        let limit = query.limit.clamp(1, MAX_LIST_LIMIT);
        let project_id = query.scope.project_id.as_deref();
        let after_session_id = query
            .after
            .as_ref()
            .map(|cursor| cursor.session_id.as_str());
        let after_last_activity = query.after.as_ref().map(|cursor| cursor.last_activity);

        let rows: Vec<(String, bool, i64)> = sqlx::query_as(
            "WITH candidates AS MATERIALIZED (
                SELECT s.session_id, s.active_turn_id,
                       COALESCE(json_extract(s.binding_json, '$._execution_scope.last_activity'), 0) AS last_activity,
                       COALESCE(json_extract(s.binding_json, '$._execution_scope'), (
                           SELECT CASE json_extract(a.request_json, '$.type')
                               WHEN 'run' THEN json_extract(a.request_json, '$.params.context')
                               WHEN 'compaction' THEN json_extract(a.request_json, '$.context')
                           END
                           FROM turn_admissions a
                           WHERE a.session_id = s.session_id AND a.generation = s.generation
                             AND json_extract(a.request_json, '$.type') IN ('run','compaction')
                           ORDER BY a.first_offset LIMIT 1
                       )) AS scope
                FROM sessions s
                WHERE s.retired = 0
                  AND json_extract(s.binding_json, '$.session_id') = s.session_id
                  AND json_extract(s.binding_json, '$.workspace.user_id') = ?
                  AND json_extract(s.binding_json, '$.workspace.workspace_id') = ?
            )
            SELECT session_id, active_turn_id IS NOT NULL, last_activity FROM candidates
            WHERE json_extract(scope, '$.tree_identity.type') = 'primary'
              AND json_type(scope, '$.project_id') IN ('null','text')
              AND json_extract(scope, '$.project_id') IS ?
              AND (? IS NULL OR last_activity < ? OR (last_activity = ? AND session_id > ?))
            ORDER BY last_activity DESC, session_id ASC LIMIT ?",
        )
        .bind(&query.scope.user_id)
        .bind(&query.scope.workspace_id)
        .bind(project_id)
        .bind(after_session_id)
        .bind(after_last_activity)
        .bind(after_last_activity)
        .bind(after_session_id)
        .bind((limit + 1) as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;

        let has_more = rows.len() > limit;
        let entries = rows
            .into_iter()
            .take(limit)
            .map(
                |(session_id, has_active_turn, last_activity)| WorkerPrimarySessionEntry {
                    session_id,
                    has_active_turn,
                    last_activity,
                },
            )
            .collect();
        Ok(WorkerPrimarySessionPage { entries, has_more })
    }
}

pub(crate) async fn resolve_session_scope<'e, E>(
    executor: E,
    session_id: &str,
    binding_json: &str,
    generation: i64,
    max_last_offset: Option<i64>,
) -> TalosResult<Option<StoredSessionScope>>
where
    E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
{
    let binding: serde_json::Value = decode(binding_json)?;
    if binding
        .get(SESSION_SCOPE_FIELD)
        .is_some_and(|v| !v.is_null())
    {
        return extract_stored_session_scope(binding_json);
    }
    // Legacy admissions store the typed context at different paths. A missing
    // project field cannot establish membership in the no-project scope.
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT CASE json_extract(request_json, '$.type')
            WHEN 'run' THEN json_extract(request_json, '$.params.context')
            WHEN 'compaction' THEN json_extract(request_json, '$.context')
         END FROM turn_admissions
         WHERE session_id = ? AND generation = ? AND (? IS NULL OR last_offset <= ?)
           AND json_extract(request_json, '$.type') IN ('run','compaction')
         ORDER BY first_offset LIMIT 1",
    )
    .bind(session_id)
    .bind(generation)
    .bind(max_last_offset)
    .bind(max_last_offset)
    .fetch_optional(executor)
    .await
    .map_err(database_error)?;
    let Some(raw) = raw else { return Ok(None) };
    let mut value: serde_json::Value = decode(&raw)?;
    if value.get("project_id").is_none() {
        return Ok(None);
    }
    value["last_activity"] = 0.into();
    serde_json::from_value(value)
        .map(Some)
        .map_err(|error| TalosError::internal_with_source("Decode Worker admission scope.", error))
}

#[cfg(test)]
#[path = "session_list_tests.rs"]
mod tests;
