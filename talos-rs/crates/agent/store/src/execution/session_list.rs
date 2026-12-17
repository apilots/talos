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
    /// None lists all projects and unassigned Sessions for this account.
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
}

pub struct WorkerSessionHistoryState {
    pub generation: u64,
    pub active_turn_id: Option<String>,
    pub completed_until: i64,
}

pub(crate) fn extract_stored_session_scope(
    binding_json: &str,
) -> TalosResult<Option<StoredSessionScope>> {
    let value: serde_json::Value = decode(binding_json)?;
    let Some(scope) = value.get(SESSION_SCOPE_FIELD) else {
        return Ok(None);
    };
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
        Ok(Some(WorkerCallerSessionInfo {
            binding,
            generation: generation as u64,
            retired: retired != 0,
            active_turn_id,
        }))
    }

    /// Resolve direct lookups independently of any previously returned list page.
    /// The completed offset freezes history while active status remains live.
    pub async fn primary_session_history_state(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> TalosResult<WorkerSessionHistoryState> {
        if session_id.trim().is_empty() || user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let _reader = self.session_gate(session_id)?.read_owned().await;
        let row: Option<(String, i64, Option<String>, i64)> = sqlx::query_as(
            "SELECT binding_json, generation, active_turn_id, COALESCE((
                SELECT MAX(event_offset) FROM agent_events e
                WHERE e.session_id = s.session_id AND e.generation = s.generation
                  AND json_extract(e.settlement_json, '$.type') = 'finished'
             ), 0) FROM sessions s WHERE session_id = ? AND retired = 0
             AND json_extract(binding_json, '$.session_id') = s.session_id
             AND json_extract(binding_json, '$.workspace.user_id') = ?",
        )
        .bind(session_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let (binding, generation, active_turn_id, completed_until) =
            row.ok_or_else(TalosError::authorization_denied)?;
        let scope =
            resolve_session_scope(&self.pool, session_id, &binding, generation, None).await?;
        if !matches!(
            scope.map(|s| s.tree_identity),
            Some(SessionTreeIdentity::Primary)
        ) {
            return Err(TalosError::authorization_denied());
        }
        Ok(WorkerSessionHistoryState {
            generation: generation as u64,
            active_turn_id,
            completed_until,
        })
    }

    /// Validate both offsets against this generation. A checksum alone does
    /// not establish that a cursor refers to real history boundaries.
    pub async fn is_history_cursor(
        &self,
        session_id: &str,
        generation: u64,
        after: i64,
        until: i64,
    ) -> TalosResult<bool> {
        sqlx::query_scalar(
            "SELECT COUNT(*) = 2 FROM agent_events
             WHERE session_id = ? AND generation = ? AND event_offset IN (?, ?)
               AND (json_extract(settlement_json, '$.type') = 'finished'
                    OR (event_offset = ? AND event_kind IN ('messageStarted','messageCompleted')))",
        )
        .bind(session_id)
        .bind(generation as i64)
        .bind(after)
        .bind(until)
        .bind(after)
        .fetch_one(&self.pool)
        .await
        .map_err(database_error)
    }

    pub async fn list_primary_sessions(
        &self,
        query: &WorkerSessionListQuery,
    ) -> TalosResult<WorkerPrimarySessionPage> {
        if query.scope.user_id.trim().is_empty()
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
            )
            SELECT session_id, active_turn_id IS NOT NULL, last_activity FROM candidates
            WHERE json_extract(scope, '$.tree_identity.type') = 'primary'
              AND (? IS NULL OR json_extract(scope, '$.project_id') = ?)
              AND (? IS NULL OR last_activity < ? OR (last_activity = ? AND session_id > ?))
            ORDER BY last_activity DESC, session_id ASC LIMIT ?",
        )
        .bind(&query.scope.user_id)
        .bind(project_id)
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
    // Legacy admissions store the typed context at different paths.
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
    value["last_activity"] = 0.into();
    serde_json::from_value(value)
        .map(Some)
        .map_err(|error| TalosError::internal_with_source("Decode Worker admission scope.", error))
}

#[cfg(test)]
#[path = "session_list_tests.rs"]
mod tests;
