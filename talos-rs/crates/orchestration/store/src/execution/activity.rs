//! Authorized Session-lifetime snapshots share the owning Worker execution database.

use agent_protocol::{AgentSessionContext, MAX_EXECUTION_EVENT_BYTES};
use sqlx::{Sqlite, Transaction};
use talos_agent_api::{
    AgentActivityScope, AgentActivityTarget, AgentForegroundState, AgentSessionActivity,
    AgentSessionActivityCursor, AgentSessionActivityEvent,
};
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::{database_error, decode, encode, WorkerExecutionStore};

type StoredActivity = (i64, i64, String);

impl WorkerExecutionStore {
    /// Recover retained connection facts after the host acquires the Worker namespace lock.
    /// No Provider work is resumed, and foreground/background outcomes remain unmodified.
    pub async fn recover_activity_connections(&self) -> TalosResult<usize> {
        let mut after: Option<String> = None;
        let mut recovered = 0;
        loop {
            let rows: Vec<(String, String, i64, String)> = sqlx::query_as(
                "SELECT s.session_id,s.binding_json,s.generation,a.activity_json FROM sessions s JOIN session_activity a ON a.session_id=s.session_id AND a.generation=s.generation WHERE s.retired=0 AND (? IS NULL OR s.session_id>?) AND a.event_offset=(SELECT MAX(latest.event_offset) FROM session_activity latest WHERE latest.session_id=s.session_id AND latest.generation=s.generation) ORDER BY s.session_id LIMIT 64",
            ).bind(after.as_deref()).bind(after.as_deref()).fetch_all(&self.pool).await.map_err(database_error)?;
            if rows.is_empty() {
                return Ok(recovered);
            }
            for (session_id, binding, generation, json) in rows {
                after = Some(session_id);
                let session: AgentSessionContext = decode(&binding)?;
                let mut activity: AgentSessionActivity = decode(&json)?;
                let mut changed = activity.connection
                    != talos_agent_api::AgentSessionConnectionState::Disconnected;
                activity.connection = talos_agent_api::AgentSessionConnectionState::Disconnected;
                for action in &mut activity.pending_actions {
                    if matches!(
                        action.state,
                        talos_types::UserActionState::Pending
                            | talos_types::UserActionState::ResponseAccepted
                    ) {
                        action.state = talos_types::UserActionState::ExecutionUnknown;
                        changed = true;
                    }
                }
                if changed {
                    self.append_activity(
                        &session,
                        generation as u64,
                        activity,
                        chrono::Utc::now().timestamp(),
                    )
                    .await?;
                    recovered += 1;
                }
            }
        }
    }

    /// Replace the retained Provider snapshot without admitting or extending a foreground Turn.
    /// The expected generation fences callbacks retained by a cleared Session handle.
    pub async fn append_activity(
        &self,
        session: &AgentSessionContext,
        expected_generation: u64,
        activity: AgentSessionActivity,
        occurred_at: i64,
    ) -> TalosResult<AgentSessionActivityEvent> {
        activity.validate()?;
        let json = encode(&activity)?;
        if json.len() > MAX_EXECUTION_EVENT_BYTES {
            return Err(TalosError::new(
                ErrorCode::SessionBudgetExceeded,
                "Session activity exceeds its serialized snapshot limit.",
            ));
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        sqlx::query("UPDATE sessions SET generation=generation WHERE session_id=?")
            .bind(&session.session_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        let generation = activity_binding(&mut tx, session).await?;
        require_generation(generation, expected_generation)?;
        let offset = sqlx::query("INSERT INTO session_activity(session_id,generation,occurred_at,activity_json) VALUES (?,?,?,?)")
            .bind(&session.session_id).bind(generation as i64).bind(occurred_at).bind(json)
            .execute(&mut *tx).await.map_err(database_error)?.last_insert_rowid();
        sqlx::query(
            "DELETE FROM session_activity WHERE session_id=? AND generation=? AND event_offset<>?",
        )
        .bind(&session.session_id)
        .bind(generation as i64)
        .bind(offset)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(AgentSessionActivityEvent {
            cursor: activity_cursor(session, generation, offset),
            occurred_at,
            activity,
        })
    }

    /// Return the latest full snapshot in the current authorized generation.
    pub async fn activity_snapshot(
        &self,
        session: &AgentSessionContext,
    ) -> TalosResult<Option<AgentSessionActivityEvent>> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        if !activity_session_exists(&mut tx, session).await? {
            return Ok(None);
        }
        let generation = activity_binding(&mut tx, session).await?;
        let row: Option<StoredActivity> = sqlx::query_as("SELECT event_offset,occurred_at,activity_json FROM session_activity WHERE session_id=? AND generation=? ORDER BY event_offset DESC LIMIT 1")
            .bind(&session.session_id).bind(generation as i64)
            .fetch_optional(&mut *tx).await.map_err(database_error)?;
        let event = row
            .map(|row| activity_event(session, generation, row))
            .transpose()?;
        tx.commit().await.map_err(database_error)?;
        Ok(event)
    }

    /// Validate a response against the exact latest pending Session action.
    /// The Provider retains the original responder and request-session ownership.
    pub async fn activity_response_action(
        &self,
        session: &AgentSessionContext,
        expected_generation: u64,
        action_id: &str,
        response: &talos_types::UserActionResponse,
    ) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = activity_binding(&mut tx, session).await?;
        require_generation(generation, expected_generation)?;
        let row: StoredActivity = sqlx::query_as("SELECT event_offset,occurred_at,activity_json FROM session_activity WHERE session_id=? AND generation=? ORDER BY event_offset DESC LIMIT 1")
            .bind(&session.session_id).bind(generation as i64)
            .fetch_optional(&mut *tx).await.map_err(database_error)?.ok_or_else(missing_action)?;
        let event = activity_event(session, generation, row)?;
        let action = event
            .activity
            .pending_actions
            .iter()
            .find(|action| {
                action.action_id == action_id
                    && action.state == talos_types::UserActionState::Pending
            })
            .ok_or_else(missing_action)?;
        action.params.validate_response(response)?;
        tx.commit().await.map_err(database_error)
    }

    /// Authorize a targeted cancellation from committed capability and lifecycle state.
    /// The Provider must revalidate its live state and owns the actual cancellation.
    /// Acceptance must never be presented as observed completion.
    pub async fn activity_cancel_target(
        &self,
        session: &AgentSessionContext,
        expected_generation: u64,
        target: &AgentActivityTarget,
    ) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = activity_binding(&mut tx, session).await?;
        require_generation(generation, expected_generation)?;
        let row: StoredActivity = sqlx::query_as("SELECT event_offset,occurred_at,activity_json FROM session_activity WHERE session_id=? AND generation=? ORDER BY event_offset DESC LIMIT 1")
            .bind(&session.session_id).bind(generation as i64)
            .fetch_optional(&mut *tx).await.map_err(database_error)?.ok_or_else(missing_target)?;
        let event = activity_event(session, generation, row)?;
        tx.commit().await.map_err(database_error)?;
        let cancellable = match target {
            AgentActivityTarget::Foreground => {
                event.activity.connection == talos_agent_api::AgentSessionConnectionState::Connected
                    && matches!(
                        event.activity.foreground,
                        AgentForegroundState::Running | AgentForegroundState::RequiresAction
                    )
            }
            AgentActivityTarget::ToolCall {
                scope,
                tool_call_id,
            } => {
                let (tools, _) = scoped_entities(&event.activity, scope)?;
                let tool = tools
                    .iter()
                    .find(|tool| tool.tool_call_id == *tool_call_id)
                    .ok_or_else(missing_target)?;
                tool.cancellable && !tool.status.is_terminal()
            }
            AgentActivityTarget::Terminal { scope, terminal_id } => {
                let (_, terminals) = scoped_entities(&event.activity, scope)?;
                let terminal = terminals
                    .iter()
                    .find(|terminal| terminal.terminal_id == *terminal_id)
                    .ok_or_else(missing_target)?;
                terminal.cancellable && terminal.exit_status.is_none()
            }
            AgentActivityTarget::Child { session_id } => {
                let child = event
                    .activity
                    .children
                    .iter()
                    .find(|child| child.session_id == *session_id)
                    .ok_or_else(missing_target)?;
                child.cancellable && child.foreground != AgentForegroundState::Idle
            }
        };
        if !cancellable {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "The selected Session activity does not currently support cancellation.",
            ));
        }
        Ok(())
    }
}

fn scoped_entities<'a>(
    activity: &'a AgentSessionActivity,
    scope: &AgentActivityScope,
) -> TalosResult<(
    &'a [talos_agent_api::AgentSessionTool],
    &'a [talos_agent_api::AgentSessionTerminal],
)> {
    match scope {
        AgentActivityScope::Root => Ok((&activity.tools, &activity.terminals)),
        AgentActivityScope::Child { session_id } => {
            let child = activity
                .children
                .iter()
                .find(|child| child.session_id == *session_id)
                .ok_or_else(missing_target)?;
            Ok((&child.tools, &child.terminals))
        }
    }
}

async fn activity_session_exists(
    tx: &mut Transaction<'_, Sqlite>,
    session: &AgentSessionContext,
) -> TalosResult<bool> {
    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE session_id=?")
        .bind(&session.session_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(database_error)?;
    Ok(exists != 0)
}

async fn activity_binding(
    tx: &mut Transaction<'_, Sqlite>,
    session: &AgentSessionContext,
) -> TalosResult<u64> {
    let (generation, _) = WorkerExecutionStore::binding(tx, session).await?;
    let retired: i64 = sqlx::query_scalar("SELECT retired FROM sessions WHERE session_id=?")
        .bind(&session.session_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(database_error)?;
    if retired != 0 {
        return Err(TalosError::new(
            ErrorCode::SessionNotFound,
            "Worker Session was permanently deleted.",
        ));
    }
    Ok(generation)
}

fn activity_cursor(
    session: &AgentSessionContext,
    generation: u64,
    offset: i64,
) -> AgentSessionActivityCursor {
    AgentSessionActivityCursor {
        session_id: session.session_id.clone(),
        generation,
        offset,
    }
}

fn activity_event(
    session: &AgentSessionContext,
    generation: u64,
    (offset, occurred_at, json): StoredActivity,
) -> TalosResult<AgentSessionActivityEvent> {
    let activity: AgentSessionActivity = decode(&json)?;
    activity.validate()?;
    Ok(AgentSessionActivityEvent {
        cursor: activity_cursor(session, generation, offset),
        occurred_at,
        activity,
    })
}

fn require_generation(actual: u64, expected: u64) -> TalosResult<()> {
    if actual != expected {
        return Err(TalosError::new(
            ErrorCode::EventCursorExpired,
            "Session activity belongs to a cleared Session generation.",
        ));
    }
    Ok(())
}

fn missing_action() -> TalosError {
    TalosError::new(
        ErrorCode::ResourceNotFound,
        "The pending Session activity action is unavailable.",
    )
}

fn missing_target() -> TalosError {
    TalosError::new(
        ErrorCode::ResourceNotFound,
        "The selected Session activity is unavailable.",
    )
}

#[cfg(test)]
#[path = "activity_tests.rs"]
mod tests;
