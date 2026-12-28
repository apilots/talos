//! Local Session discovery over persisted execution scope metadata.
use agent_protocol::AgentSessionContext;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{SessionTreeIdentity, DEFAULT_SESSION_TITLE};

use super::{database_error, decode, SqliteExecutionStore};

const SESSION_SCOPE_FIELD: &str = "_execution_scope";
const MAX_LIST_LIMIT: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct StoredSessionScope {
    pub tree_identity: SessionTreeIdentity,
    pub project_id: Option<String>,
    pub last_activity: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionScope {
    pub user_id: String,
    pub session_id: Option<String>,
    pub title: Option<String>,
    /// None lists all projects and unassigned Sessions for this account.
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPageCursor {
    pub last_activity: i64,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionListQuery {
    pub scope: SessionScope,
    pub after: Option<SessionPageCursor>,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimarySessionEntry {
    pub session_id: String,
    pub title: String,
    pub has_active_turn: bool,
    pub last_activity: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimarySessionPage {
    pub entries: Vec<PrimarySessionEntry>,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimarySessionState {
    pub binding: AgentSessionContext,
    pub generation: u64,
    pub active_turn_state: Option<talos_agent_api::ActiveTurnState>,
    pub active_turn_id: Option<String>,
}

pub struct SessionHistoryState {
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
        .map_err(|error| TalosError::internal_with_source("Decode execution session scope.", error))
}

pub(crate) fn attach_stored_session_scope(
    session: &AgentSessionContext,
    scope: Option<&StoredSessionScope>,
) -> TalosResult<String> {
    let mut value = serde_json::to_value(session).map_err(|error| {
        TalosError::internal_with_source("Encode execution session binding.", error)
    })?;
    if let Some(scope) = scope {
        if let Some(object) = value.as_object_mut() {
            object.insert(
                SESSION_SCOPE_FIELD.to_string(),
                serde_json::to_value(scope).map_err(|error| {
                    TalosError::internal_with_source("Encode execution session scope.", error)
                })?,
            );
        }
    }
    serde_json::to_string(&value).map_err(|error| {
        TalosError::internal_with_source("Serialize execution session binding.", error)
    })
}

impl SqliteExecutionStore {
    /// Includes children registered by execution before their product projection exists.
    pub async fn is_swarm_private_session(&self, session_id: &str) -> TalosResult<bool> {
        Self::is_swarm_private_on(&self.pool, session_id).await
    }

    pub(in crate::execution) async fn is_swarm_private_on<'e>(
        executor: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
        session_id: &str,
    ) -> TalosResult<bool> {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM swarm_private_sessions WHERE session_id=?)")
            .bind(session_id)
            .fetch_one(executor)
            .await
            .map_err(database_error)
    }

    /// Read attribution from the same execution binding that owns the memory cursor.
    pub async fn memory_formation_state(
        &self,
        session_id: &str,
        scope: &talos_memory::MemoryScope,
    ) -> TalosResult<(u64, Option<String>)> {
        let (_, progress, project_id) = self.memory_session(session_id, scope).await?;
        Ok((progress, project_id))
    }

    /// Load the trusted execution identity for Session-scoped memory operations.
    pub async fn memory_session(
        &self,
        session_id: &str,
        scope: &talos_memory::MemoryScope,
    ) -> TalosResult<(AgentSessionContext, u64, Option<String>)> {
        let (binding, generation, progress): (String, i64, i64) = sqlx::query_as(
            "SELECT binding_json, generation, memory_processed_until FROM sessions
             WHERE session_key = ? AND binding_json IS NOT NULL AND NOT retired
             AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=sessions.session_key)",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?
        .ok_or_else(TalosError::authorization_denied)?;
        let saved: AgentSessionContext = decode(&binding)?;
        // As for history reads, the binding owns logical identity. The execution runtime
        // resolves the current local root, which may differ after a workspace move.
        if saved.session_id != session_id
            || saved.workspace.user_id != scope.user_id
            || saved.workspace.workspace_id != scope.workspace_id
        {
            return Err(TalosError::authorization_denied());
        }
        let project = resolve_session_scope(&self.pool, session_id, &binding, generation, None)
            .await?
            .and_then(|saved| saved.project_id);
        Ok((
            saved,
            u64::try_from(progress)
                .map_err(|_| TalosError::internal("Invalid memory progress."))?,
            project,
        ))
    }

    /// Only an absent row can be initialized by a trusted client.
    pub async fn primary_session_state(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> TalosResult<Option<PrimarySessionState>> {
        Ok(self
            .lookup_primary_session(session_id, user_id, /* include_history */ false)
            .await?
            .map(|(state, _)| state))
    }

    pub async fn primary_session_history_state(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> TalosResult<SessionHistoryState> {
        let (state, completed_until) = self
            .lookup_primary_session(session_id, user_id, /* include_history */ true)
            .await?
            .ok_or_else(TalosError::authorization_denied)?;
        Ok(SessionHistoryState {
            generation: state.generation,
            active_turn_id: state.active_turn_id,
            completed_until,
        })
    }

    async fn lookup_primary_session(
        &self,
        session_id: &str,
        user_id: &str,
        include_history: bool,
    ) -> TalosResult<Option<(PrimarySessionState, i64)>> {
        if session_id.trim().is_empty() || user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let _reader = self.session_gate(session_id)?.read_owned().await;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        // Returning None here would let a trusted caller initialize a private ID.
        if Self::is_swarm_private_on(&mut *tx, session_id).await? {
            return Err(TalosError::authorization_denied());
        }
        // SQLite short-circuits CASE so only reads compute the history boundary.
        type SessionRow = (String, i64, bool, Option<String>, Option<bool>, i64);
        let row: Option<SessionRow> = sqlx::query_as(
            "SELECT s.binding_json, s.generation, (s.retired OR s.kind <> 'standard'), s.active_turn_id,
                CASE WHEN c.turn_id IS NOT NULL THEN c.waiting_sequence IS NOT NULL AND c.waiting_sequence = c.last_sequence END,
                CASE WHEN ? THEN COALESCE((
                    SELECT MAX(event_offset) FROM execution_events e
                    WHERE e.session_id = s.session_key AND e.generation = s.generation
                      AND json_extract(e.settlement_json, '$.type') = 'finished'
                ), 0) ELSE 0 END
             FROM sessions s LEFT JOIN turn_checkpoints c ON c.session_id=s.session_key
               AND c.generation=s.generation AND c.turn_id=s.active_turn_id
             WHERE s.session_key = ? AND s.binding_json IS NOT NULL",
        )
        .bind(include_history)
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?;
        let Some((raw, generation, retired, active_turn_id, waiting, completed_until)) = row else {
            return Ok(None);
        };
        let binding: AgentSessionContext = decode(&raw)?;
        if retired || binding.session_id != session_id || binding.workspace.user_id != user_id {
            return Err(TalosError::authorization_denied());
        }
        let scope = resolve_session_scope(&mut *tx, session_id, &raw, generation, None).await?;
        if !matches!(
            scope.map(|s| s.tree_identity),
            Some(SessionTreeIdentity::Primary)
        ) {
            return Err(TalosError::authorization_denied());
        }
        tx.commit().await.map_err(database_error)?;
        let active_turn_state = active_turn_id
            .as_deref()
            .zip(waiting)
            .map(|(id, waiting)| self.classify_active_turn(session_id, id, waiting));
        Ok(Some((
            PrimarySessionState {
                binding,
                generation: generation as u64,
                active_turn_id,
                active_turn_state,
            },
            completed_until,
        )))
    }

    /// Validate both offsets against this generation. A checksum alone does
    /// not establish that a cursor refers to real history boundaries.
    pub async fn is_history_cursor(
        &self,
        session_id: &str,
        generation: u64,
        before: i64,
        until: i64,
    ) -> TalosResult<bool> {
        sqlx::query_scalar(
            "SELECT COUNT(*) = 2 FROM execution_events
             WHERE session_id = ? AND generation = ? AND event_offset IN (?, ?)
               AND (json_extract(settlement_json, '$.type') = 'finished'
                    OR (event_offset = ? AND event_kind IN ('messageStarted','messageCompleted')))",
        )
        .bind(session_id)
        .bind(generation as i64)
        .bind(before)
        .bind(until)
        .bind(before)
        .fetch_one(&self.pool)
        .await
        .map_err(database_error)
    }

    pub async fn list_primary_sessions(
        &self,
        query: &SessionListQuery,
    ) -> TalosResult<PrimarySessionPage> {
        let scope = &query.scope;
        if scope.user_id.trim().is_empty()
            || [&scope.project_id, &scope.session_id, &scope.title]
                .into_iter()
                .flatten()
                .any(|value| value.trim().is_empty())
        {
            return Err(TalosError::authorization_denied());
        }
        if let Some(after) = &query.after {
            if after.session_id.trim().is_empty() {
                return Err(TalosError::new(
                    ErrorCode::InvalidCursor,
                    "Execution session list cursor is invalid.",
                ));
            }
        }
        let limit = query.limit.clamp(1, MAX_LIST_LIMIT);
        // The product takes the first successful proposal in this generation.
        // Legacy bindings have no activity timestamp. Use the latest admitted
        // input's creation time without opening any execution log.
        let rows: Vec<(String, bool, i64, String)> = sqlx::query_as(
            "WITH candidates AS MATERIALIZED (
                SELECT s.session_key AS session_id, s.generation, s.active_turn_id, s.title,
                       COALESCE(json_extract(s.binding_json, '$._execution_scope.last_activity'),
                           json_extract((
                               SELECT a.request_json FROM turn_admissions a
                               WHERE a.session_id = s.session_key AND a.generation = s.generation
                                 AND json_extract(a.request_json, '$.type') IN ('run', 'input')
                               ORDER BY a.first_offset DESC LIMIT 1
                           ), '$.params.input.createdAt'), 0) AS last_activity,
                       COALESCE(json_extract(s.binding_json, '$._execution_scope'), (
                           SELECT CASE json_extract(a.request_json, '$.type')
                               WHEN 'run' THEN json_extract(a.request_json, '$.params.context')
                               WHEN 'compaction' THEN json_extract(a.request_json, '$.context')
                           END
                           FROM turn_admissions a
                           WHERE a.session_id = s.session_key AND a.generation = s.generation
                             AND json_extract(a.request_json, '$.type') IN ('run','compaction')
                           ORDER BY a.first_offset LIMIT 1
                       )) AS scope
                FROM sessions s
                WHERE s.binding_json IS NOT NULL
                  AND s.kind = 'standard' AND s.retired = 0
                  AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=s.session_key)
                  AND json_extract(s.binding_json, '$.session_id') = s.session_key
                  AND json_extract(s.binding_json, '$.workspace.user_id') = ?1
                  AND (?2 IS NULL OR s.session_key = ?2)
            ), primary_sessions AS (
                SELECT session_id, active_turn_id IS NOT NULL AS active, last_activity,
                       COALESCE(NULLIF(c.title, ''), (
                           SELECT json_extract(t.result_json, '$.outcome.title')
                           FROM session_title_results t
                           WHERE t.session_id = c.session_id AND t.generation = c.generation
                             AND json_extract(t.result_json, '$.outcome.type') = 'generated'
                           ORDER BY t.rowid LIMIT 1
                       ), ?3) AS title
                FROM candidates c
                WHERE json_extract(scope, '$.tree_identity.type') = 'primary'
                  AND (?4 IS NULL OR json_extract(scope, '$.project_id') = ?4)
            )
            SELECT session_id, active, last_activity, title FROM primary_sessions
            WHERE (?5 IS NULL OR instr(lower(title), lower(?5)) > 0)
              AND (?6 IS NULL OR last_activity < ?6 OR (last_activity = ?6 AND session_id > ?7))
            ORDER BY last_activity DESC, session_id ASC LIMIT ?8",
        )
        .bind(&scope.user_id)
        .bind(scope.session_id.as_deref())
        .bind(DEFAULT_SESSION_TITLE)
        .bind(scope.project_id.as_deref())
        .bind(scope.title.as_deref())
        .bind(query.after.as_ref().map(|cursor| cursor.last_activity))
        .bind(
            query
                .after
                .as_ref()
                .map(|cursor| cursor.session_id.as_str()),
        )
        .bind((limit + 1) as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;

        let has_more = rows.len() > limit;
        let entries = rows
            .into_iter()
            .take(limit)
            .map(
                |(session_id, has_active_turn, last_activity, title)| PrimarySessionEntry {
                    title,
                    session_id,
                    has_active_turn,
                    last_activity,
                },
            )
            .collect();
        Ok(PrimarySessionPage { entries, has_more })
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
        .map_err(|error| TalosError::internal_with_source("Decode admission scope.", error))
}

#[cfg(test)]
#[path = "session_list_tests.rs"]
mod tests;
