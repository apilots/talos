//! Agent actions stored beside their source journal facts.
use super::{conflict, database_error, SqliteExecutionStore};
use agent_protocol::AgentInputOrigin;
use sqlx::{Sqlite, Transaction};
use talos_error::{TalosError, TalosResult};

mod commit;
pub use commit::{Action, Terminal};

#[derive(Debug, sqlx::FromRow)]
pub struct WorkRecord {
    pub work_id: String,
    pub revision: i64,
    pub objective: String,
    pub project_id: Option<String>,
    pub outcome: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
pub struct Delivery {
    pub operation_id: String,
    pub request_id: String,
    pub sender: String,
    pub recipient: String,
    pub user_id: String,
    pub purpose: String,
    pub target_session: String,
    pub target_generation: i64,
    pub work_id: Option<String>,
    pub project_id: Option<String>,
    pub revision: i64,
    pub brief: String,
    pub created_at: i64,
}

impl Delivery {
    pub fn origin(&self) -> AgentInputOrigin {
        AgentInputOrigin {
            operation_id: self.operation_id.clone(),
            request_id: self.request_id.clone(),
            sender: self.sender.clone(),
            revision: self.revision as u64,
        }
    }
}

#[derive(Debug, Default)]
pub struct Collaboration {
    pub question_from: Option<String>,
    pub peers: Vec<String>,
    pub ancestors: Vec<String>,
    pub recent: Vec<WorkRecord>,
}

impl SqliteExecutionStore {
    /// Read only the deciding Agent's work with the same requester.
    pub async fn collaboration(
        &self,
        agent: &str,
        request: Option<&str>,
    ) -> TalosResult<Collaboration> {
        let question_from=sqlx::query_scalar("SELECT sender FROM agent_operations
            WHERE request_id=? AND recipient=? AND purpose='clarification' AND state='admitted' LIMIT 1")
            .bind(request).bind(agent).fetch_optional(&self.pool).await.map_err(database_error)?;
        let peers = sqlx::query_scalar(
            "SELECT b.agent_id FROM agents a JOIN agents b USING(user_id,team_id)
             WHERE a.agent_id=? AND NOT a.pending AND NOT a.retired AND a.user_id<>''
               AND NOT b.pending AND NOT b.retired AND NOT b.system
               AND b.conversation_session_id IS NOT NULL AND a.agent_id<>b.agent_id
             ORDER BY b.role,b.agent_id LIMIT 64",
        )
        .bind(agent)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        let ancestors: Vec<String> = sqlx::query_scalar(
            "WITH RECURSIVE chain(id,sender,parent,depth) AS (
                SELECT o.operation_id,o.sender,d.request_id,1 FROM agent_operations o
                JOIN agent_decisions d USING(source_offset)
                WHERE o.operation_id=? AND o.purpose='request' AND o.recipient=?
                UNION ALL
                SELECT o.operation_id,o.sender,d.request_id,c.depth+1 FROM chain c
                JOIN agent_operations o ON o.operation_id=c.parent
                JOIN agent_decisions d ON o.source_offset=d.source_offset
                WHERE o.purpose='request' AND c.depth<8
             ) SELECT sender FROM chain ORDER BY depth",
        )
        .bind(request)
        .bind(agent)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        let recent = sqlx::query_as(
            "SELECT w.work_id,w.revision,substr(w.objective,1,512) AS objective,w.project_id,substr(w.outcome,1,1024) AS outcome
             FROM agent_work w LEFT JOIN agent_operations origin ON origin.operation_id=w.request_id AND origin.purpose='request'
             WHERE w.owner_id=? AND origin.sender IS ?
             ORDER BY w.updated_at DESC,w.work_id LIMIT 20",
        ).bind(agent).bind(ancestors.first()).fetch_all(&self.pool).await.map_err(database_error)?;
        Ok(Collaboration {
            question_from,
            peers,
            ancestors,
            recent,
        })
    }

    pub async fn pending_agent_deliveries(
        &self,
        after: Option<(i64, &str)>,
    ) -> TalosResult<Vec<(i64, String)>> {
        let (offset, id) = after.unwrap_or((0, ""));
        sqlx::query_as(
            "SELECT o.source_offset,o.operation_id FROM agent_operations o
             JOIN execution_events e ON e.event_offset=o.source_offset
             WHERE o.state='pending' AND e.settled=1 AND (o.source_offset,o.operation_id)>(?,?)
             ORDER BY o.source_offset,o.operation_id LIMIT 32",
        )
        .bind(offset)
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)
    }

    pub async fn agent_delivery(&self, id: &str) -> TalosResult<Option<Delivery>> {
        sqlx::query_as(
            "SELECT o.operation_id,o.request_id,o.sender,o.recipient,b.user_id,o.purpose,
                    o.target_session,o.target_generation,o.work_id,w.project_id,o.revision,o.brief,o.created_at
             FROM agent_operations o JOIN agent_session_roots r ON r.session_id=o.target_session
             JOIN agents b ON b.agent_id=o.recipient AND b.pending=0 AND b.retired=0
             JOIN agents a ON a.agent_id=o.sender AND a.pending=0 AND a.retired=0
             JOIN execution_events e ON e.event_offset=o.source_offset
             JOIN sessions s ON s.session_key=e.session_id AND s.generation=e.generation AND NOT s.retired
             LEFT JOIN agent_work w ON w.work_id=o.work_id
             LEFT JOIN sessions t ON t.session_key=o.target_session
             WHERE o.operation_id=? AND o.state='pending' AND e.settled
               AND r.writable AND r.agent_id=b.agent_id AND a.user_id=b.user_id AND a.user_id=s.user_id
               AND (a.agent_id=b.agent_id OR a.team_id=b.team_id)
               AND COALESCE(t.generation,0)=o.target_generation AND NOT COALESCE(t.retired,0)
               AND (o.work_id IS NULL OR (w.revision=o.revision AND w.current_root=o.target_session))",
        ).bind(id).fetch_optional(&self.pool).await.map_err(database_error)
    }

    /// Consume the committed operation inside the same transaction as the journal admission.
    pub(super) async fn admit_agent_input(
        tx: &mut Transaction<'_, Sqlite>,
        origin: &AgentInputOrigin,
        session: &agent_protocol::AgentSessionContext,
        generation: u64,
        turn: &str,
    ) -> TalosResult<()> {
        let changed = sqlx::query(
            "UPDATE agent_operations AS o SET state='admitted',admitted_turn=?
             WHERE operation_id=? AND request_id=? AND sender=? AND revision=? AND state='pending'
               AND target_session=? AND target_generation=? AND recipient=?
               AND EXISTS(SELECT 1 FROM execution_events e
                   JOIN sessions s ON s.session_key=e.session_id AND s.generation=e.generation
                   JOIN agents a ON a.agent_id=o.sender AND a.pending=0 AND NOT a.retired
                   JOIN agents b ON b.agent_id=o.recipient AND b.pending=0 AND NOT b.retired
                   JOIN agent_session_roots r ON r.session_id=o.target_session AND r.agent_id=b.agent_id
                   WHERE e.event_offset=o.source_offset AND e.settled AND NOT s.retired AND r.writable
                     AND a.user_id=b.user_id AND a.user_id=s.user_id AND (a.agent_id=b.agent_id OR a.team_id=b.team_id))
               AND (o.work_id IS NULL OR EXISTS(SELECT 1 FROM agent_work w WHERE w.work_id=o.work_id
                   AND w.revision=o.revision AND w.current_root=o.target_session))",
        ).bind(turn).bind(&origin.operation_id).bind(&origin.request_id).bind(&origin.sender)
            .bind(origin.revision as i64).bind(&session.session_id).bind(generation as i64)
            .bind(&session.bound_agent_id).execute(&mut **tx).await.map_err(database_error)?;
        if changed.rows_affected() != 1 {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }
}

impl SqliteExecutionStore {
    pub async fn legacy_primary_event(&self, session: &str, offset: i64) -> TalosResult<bool> {
        sqlx::query_scalar("SELECT primary_legacy_offset>=? FROM sessions WHERE session_key=?")
            .bind(offset)
            .bind(session)
            .fetch_one(&self.pool)
            .await
            .map_err(database_error)
    }
}

#[cfg(test)]
mod tests;
