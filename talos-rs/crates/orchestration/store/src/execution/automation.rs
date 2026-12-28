//! Goal and Loop persistence shares the execution journal writer transaction.
use super::{database_error, decode, encode, SqliteExecutionStore};
use agent_protocol::AgentContext;
use sqlx::{Sqlite, Transaction};
use std::sync::Arc;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessageBlockContent, AgentTurnRef, AgentUserContent,
    AgentUserInput,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    AutomationTurnOrigin, GoalStatus, LoopStatus, LoopWakeDecision, SessionAutomationSnapshot,
    SessionGoal, SessionLoop, SessionTreeIdentity,
};
mod definitions;
mod facts;
mod routines;

#[derive(Clone)]
pub struct SqliteExecutionAutomationStore {
    history: Arc<SqliteExecutionStore>,
}

impl SqliteExecutionStore {
    /// Internal cross-process invalidation marker, independent of the public snapshot revision.
    pub async fn automation_change_token(&self, session_id: &str) -> TalosResult<Option<Vec<u8>>> {
        sqlx::query_scalar::<_, Option<Vec<u8>>>(
            "SELECT change_token FROM automation_sessions WHERE session_id=?",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .map(Option::flatten)
        .map_err(database_error)
    }
}

impl SqliteExecutionAutomationStore {
    pub fn new(history: Arc<SqliteExecutionStore>) -> Self {
        Self { history }
    }

    pub async fn register_session(
        &self,
        owner: &str,
        context: &AgentContext,
        peer: &str,
    ) -> TalosResult<()> {
        if context.session.session_kind == talos_types::SessionKind::Work
            || owner.trim().is_empty()
            || context.session.session_id.is_empty()
            || !matches!(context.tree_identity, SessionTreeIdentity::Primary)
        {
            return Err(TalosError::authorization_denied());
        }
        let mut saved = context.clone();
        saved.turn_id.clear();
        saved.history_cursor = None;
        saved.model = None;
        let id = &context.session.session_id;
        let result=sqlx::query("INSERT INTO automation_sessions(session_id,owner,context_json,coordinator_id)
            SELECT ?,?,?,? WHERE (? <> 'primary' OR EXISTS(SELECT 1 FROM agent_session_roots WHERE session_id=? AND agent_id=? AND kind='primary' AND writable))
              AND NOT EXISTS(SELECT 1 FROM sessions WHERE session_key=?
                  AND (kind<>? OR retired OR read_only OR tree_root_session_id IS NOT NULL))
              AND NOT EXISTS(SELECT 1 FROM child_sessions WHERE session_id=?)
            ON CONFLICT(session_id) DO UPDATE SET context_json=excluded.context_json,coordinator_id=excluded.coordinator_id
            WHERE owner=excluded.owner
            AND json_extract(context_json,'$.session.session_kind')=json_extract(excluded.context_json,'$.session.session_kind')
            AND json_extract(context_json,'$.session.provider_kind')=json_extract(excluded.context_json,'$.session.provider_kind')
            AND COALESCE(json_extract(context_json,'$.session.bound_agent_id'),'')=COALESCE(json_extract(excluded.context_json,'$.session.bound_agent_id'),'')
            AND json_extract(context_json,'$.session.workspace.workspace_id')=json_extract(excluded.context_json,'$.session.workspace.workspace_id')
            AND json_extract(context_json,'$.session.workspace.user_id')=json_extract(excluded.context_json,'$.session.workspace.user_id')")
            .bind(id).bind(owner).bind(encode(&saved)?).bind(peer).bind(context.session.session_kind.as_str()).bind(id).bind(&context.session.bound_agent_id).bind(id).bind(context.session.session_kind.as_str()).bind(id)
            .execute(&self.history.pool).await.map_err(database_error)?;
        if result.rows_affected() != 1 {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    pub async fn binding(&self, id: &str) -> TalosResult<Option<(String, AgentContext, String)>> {
        let row: Option<(String, String, String)> = sqlx::query_as(
            "SELECT owner,context_json,coordinator_id FROM automation_sessions WHERE session_id=?",
        )
        .bind(id)
        .fetch_optional(&self.history.pool)
        .await
        .map_err(database_error)?;
        row.map(|(owner, body, peer)| Ok((owner, decode(&body)?, peer)))
            .transpose()
    }

    async fn writer(&self, id: &str) -> TalosResult<Transaction<'_, Sqlite>> {
        let mut tx = self.history.pool.begin().await.map_err(database_error)?;
        let update = sqlx::query("UPDATE automation_sessions SET owner=owner WHERE session_id=?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        if update.rows_affected() != 1 {
            return Err(missing());
        }
        Ok(tx)
    }

    pub async fn active_turn(
        &self,
        id: &str,
    ) -> TalosResult<
        Option<(
            AgentTurnRef,
            talos_agent_api::ActiveTurnState,
            Option<String>,
        )>,
    > {
        let Some((turn, state)) = self.history.active_turn_state(id).await? else {
            return Ok(None);
        };
        let row:Option<(Option<String>,)>=sqlx::query_as("SELECT json_extract(a.request_json,'$.params.input.messageId') FROM turn_admissions a
            JOIN sessions s ON s.session_key=a.session_id AND s.generation=a.generation WHERE a.session_id=? AND a.turn_id=? AND s.active_turn_id=a.turn_id ORDER BY a.first_offset LIMIT 1")
            .bind(id).bind(&turn.turn_id).fetch_optional(&self.history.pool).await.map_err(database_error)?;
        Ok(row.map(|(message,)| (turn, state, message)))
    }

    pub async fn snapshot(&self, session_id: &str) -> TalosResult<SessionAutomationSnapshot> {
        let mut tx = self.history.pool.begin().await.map_err(database_error)?;
        let goal:Option<String>=sqlx::query_scalar("SELECT body FROM automation_definitions WHERE session_id=? AND kind='goal' AND status IN ('active','paused','complete') ORDER BY (status='complete'),created_at DESC,id DESC LIMIT 1")
            .bind(session_id).fetch_optional(&mut *tx).await.map_err(database_error)?;
        let loops:Vec<String>=sqlx::query_scalar("SELECT body FROM automation_definitions WHERE session_id=? AND kind='loop' AND status='active' AND cleared=0 ORDER BY created_at,id")
            .bind(session_id).fetch_all(&mut *tx).await.map_err(database_error)?;
        Ok(SessionAutomationSnapshot {
            session_id: session_id.into(),
            goal: goal.as_deref().map(decode).transpose()?,
            loops: loops
                .iter()
                .map(|body| decode(body))
                .collect::<TalosResult<_>>()?,
        })
    }

    async fn definition<T: serde::de::DeserializeOwned>(
        &self,
        id: &str,
        kind: &str,
    ) -> TalosResult<T> {
        let body: String = sqlx::query_scalar(
            "SELECT body FROM automation_definitions WHERE kind=? AND id=? AND cleared=0",
        )
        .bind(kind)
        .bind(id)
        .fetch_optional(&self.history.pool)
        .await
        .map_err(database_error)?
        .ok_or_else(missing)?;
        decode(&body)
    }
    pub async fn goal(&self, id: &str) -> TalosResult<SessionGoal> {
        self.definition(id, "goal").await
    }
    pub async fn loop_task(&self, id: &str) -> TalosResult<SessionLoop> {
        self.definition(id, "loop").await
    }
    async fn definitions<T: serde::de::DeserializeOwned>(
        &self,
        id: &str,
        kind: &str,
    ) -> TalosResult<Vec<T>> {
        let rows:Vec<String>=sqlx::query_scalar("SELECT body FROM automation_definitions WHERE session_id=? AND kind=? AND cleared=0 ORDER BY created_at,id")
            .bind(id).bind(kind).fetch_all(&self.history.pool).await.map_err(database_error)?;
        rows.iter().map(|body| decode(body)).collect()
    }
    pub async fn loops(&self, id: &str) -> TalosResult<Vec<SessionLoop>> {
        self.definitions(id, "loop").await
    }

    pub async fn list(
        &self,
        user_id: &str,
        request: &talos_types::AutomationListRequest,
    ) -> TalosResult<talos_types::AutomationListResponse> {
        use talos_types::{AutomationListEntry, AutomationListResponse, AutomationListScope};
        let ended = request.scope == AutomationListScope::Ended;
        let limit = request.limit.unwrap_or(50).clamp(1, 200) as usize;
        let mut rows:Vec<(String,String,String)>=sqlx::query_as("SELECT d.id,d.kind,d.body FROM automation_definitions d JOIN automation_sessions s USING(session_id)
            WHERE s.owner=? AND (? IS NULL OR d.session_id=?) AND d.cleared=0 AND d.id>?
            AND (json_extract(s.context_json,'$.session.session_kind')='standard'
              OR EXISTS(SELECT 1 FROM agent_session_roots r WHERE r.session_id=d.session_id AND r.kind='primary'
                AND r.agent_id=json_extract(s.context_json,'$.session.bound_agent_id') AND r.writable))
            AND NOT EXISTS(SELECT 1 FROM sessions t WHERE t.session_key=d.session_id
                AND (t.kind='work' OR t.read_only OR t.retired OR t.tree_root_session_id IS NOT NULL))
            AND ((? AND d.status IN ('complete','stopped')) OR (NOT ? AND d.status IN ('active','paused')))
            ORDER BY d.id LIMIT ?")
            .bind(user_id).bind(&request.session_id).bind(&request.session_id).bind(request.cursor.as_deref().unwrap_or(""))
            .bind(ended).bind(ended).bind(limit as i64+1).fetch_all(&self.history.pool).await.map_err(database_error)?;
        let next_cursor = (rows.len() > limit).then(|| rows[limit - 1].0.clone());
        rows.truncate(limit);
        let data = rows
            .into_iter()
            .map(|(_, kind, body)| {
                Ok(if kind == "goal" {
                    AutomationListEntry::Goal {
                        goal: decode(&body)?,
                    }
                } else {
                    AutomationListEntry::Loop {
                        loop_task: decode(&body)?,
                    }
                })
            })
            .collect::<TalosResult<_>>()?;
        Ok(AutomationListResponse { data, next_cursor })
    }

    pub async fn active_sessions(&self) -> TalosResult<Vec<String>> {
        sqlx::query_scalar(
            "SELECT DISTINCT session_id FROM automation_definitions
             WHERE status='active' AND cleared=0 ORDER BY session_id",
        )
        .fetch_all(&self.history.pool)
        .await
        .map_err(database_error)
    }
}
fn missing() -> TalosError {
    TalosError::new(
        ErrorCode::ResourceNotFound,
        "Automation object or Turn was not found.",
    )
}
fn conflict() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Session automation changed or conflicts with its current mode.",
    )
}

pub(super) use definitions::admit;
mod receipts;
#[cfg(test)]
mod tests;
pub(super) use receipts::missing_registration;

pub(super) use routines::stop_request;
