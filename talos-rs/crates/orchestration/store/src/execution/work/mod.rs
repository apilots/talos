//! Agent actions stored beside their source journal facts.
use super::{conflict, database_error, SqliteExecutionStore};
use agent_protocol::AgentInputOrigin;
use sqlx::{Sqlite, Transaction};
use talos_error::{TalosError, TalosResult};

mod commit;
mod exchange;
mod stop;
pub use commit::{Action, Terminal};

pub struct DelegationSnapshot {
    pub items: Vec<talos_types::AgentDelegation>,
    pub completed_ids: Vec<String>,
}

// One decision can select at most eight Work items. Recall can replace older candidates.
const RECENT_WORK_LIMIT: usize = 8;

#[derive(Debug, sqlx::FromRow)]
pub struct WorkRecord {
    pub work_id: String,
    pub revision: i64,
    pub title: Option<String>,
    pub project_id: Option<String>,
    pub reviewable: bool,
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
    pub file_ids: Option<String>,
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
    pub peers: Vec<(String, String, String)>,
    pub ancestors: Vec<String>,
    pub recent: Vec<WorkRecord>,
}

impl SqliteExecutionStore {
    /// Prompt construction and decision validation use the same admitted input.
    /// Internal evidence, including joined results, cannot initiate a history search.
    pub async fn collaboration_for_turn(
        &self,
        agent: &str,
        request: Option<&str>,
        turn: &talos_agent_api::AgentTurnRef,
    ) -> TalosResult<Collaboration> {
        let mut scope = self.collaboration(agent, request).await?;
        if request.is_some() || scope.recent.len() < RECENT_WORK_LIMIT {
            return Ok(scope);
        }
        let input: Option<String> = sqlx::query_scalar(
            "SELECT json_extract(a.request_json,'$.params.input') FROM turn_admissions a
             JOIN sessions s ON s.session_key=a.session_id AND s.generation=a.generation
             JOIN agents g ON g.conversation_session_id=s.session_key AND g.retired=0
             JOIN primary_user_inputs u ON u.session_id=a.session_id AND u.generation=a.generation
               AND u.turn_id=a.turn_id AND u.event_offset BETWEEN a.first_offset AND a.last_offset
             WHERE g.agent_id=? AND s.kind='primary' AND a.session_id=? AND a.turn_id=?
             ORDER BY a.first_offset LIMIT 1",
        )
        .bind(agent)
        .bind(&turn.session_id)
        .bind(&turn.turn_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let Some(input) = input else { return Ok(scope) };
        let message = super::decode(&input)?;
        let text = agent_protocol::placement_text_blocks(&message).join(" ");
        let terms: Vec<_> = text
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
            .filter(|term| (2..=96).contains(&term.len()))
            .take(64)
            .collect();
        if terms.is_empty() {
            return Ok(scope);
        }

        // Match exact IDs at any age. Bound keyword work to recent authorized
        // summaries and titles; never scan execution messages or private files.
        let mut matches: Vec<WorkRecord> = sqlx::query_as(
            "WITH candidates AS MATERIALIZED (
                SELECT w.work_id,w.revision,w.title,w.project_id,w.updated_at,
                       substr(w.objective,1,512) AS objective,substr(w.outcome,1,1024) AS outcome,
                       (SELECT nullif(trim(s.title),'') FROM agent_work_roots r JOIN sessions s ON s.session_key=r.session_id
                        WHERE r.work_id=w.work_id ORDER BY s.created_at DESC LIMIT 1) AS session_title
                FROM agent_work w
                WHERE w.owner_id=?2 AND w.work_id IN (
                    SELECT work_id FROM (SELECT work_id FROM agent_work WHERE owner_id=?2
                                          ORDER BY updated_at DESC,work_id LIMIT 256)
                    UNION SELECT value FROM json_each(?1))
                  AND NOT EXISTS (SELECT 1 FROM agent_operations o
                                  WHERE o.operation_id=w.request_id AND o.purpose='request')
             )
             SELECT work_id,revision,coalesce(nullif(trim(title),''),session_title) AS title,
                    project_id,outcome IS NOT NULL AS reviewable FROM candidates
             JOIN json_each(?1) ON work_id=value OR (key<8 AND
                 instr(lower(objective || ' ' || coalesce(outcome,'') || ' ' ||
                             coalesce(title,'') || ' ' || coalesce(session_title,'')),lower(value))>0)
             GROUP BY work_id ORDER BY max(work_id=value) DESC,count(DISTINCT value) DESC,
                 updated_at DESC,work_id LIMIT 8",
        )
        .bind(super::encode(&terms)?)
        .bind(agent)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        scope
            .recent
            .retain(|w| !matches.iter().any(|m| m.work_id == w.work_id));
        matches.append(&mut scope.recent);
        matches.truncate(RECENT_WORK_LIMIT);
        scope.recent = matches;
        Ok(scope)
    }

    /// Read only the deciding Agent's work with the same requester.
    async fn collaboration(
        &self,
        agent: &str,
        request: Option<&str>,
    ) -> TalosResult<Collaboration> {
        // The delegator receives a clarification under the outgoing request ID.
        // Its empty inbound ancestry must never select the direct user's Work.
        if let Some(request) = request {
            let question: Option<(String, bool)> = sqlx::query_as(
                "SELECT sender, state='admitted' AS active FROM agent_operations
                 WHERE request_id=? AND recipient=? AND purpose='clarification'
                 ORDER BY active DESC, source_offset DESC LIMIT 1",
            )
            .bind(request)
            .bind(agent)
            .fetch_optional(&self.pool)
            .await
            .map_err(database_error)?;
            if let Some((sender, active)) = question {
                return Ok(Collaboration {
                    question_from: active.then_some(sender),
                    ..Default::default()
                });
            }
        }
        let peers = sqlx::query_as(
            "SELECT b.agent_id,b.name,b.role FROM agents a JOIN agents b USING(user_id,team_id)
             WHERE a.agent_id=? AND NOT a.retired AND a.user_id<>''
               AND NOT b.retired AND NOT b.system
               AND b.conversation_session_id IS NOT NULL AND b.role IS NOT NULL AND a.agent_id<>b.agent_id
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
            "SELECT w.work_id,w.revision,w.project_id,w.outcome IS NOT NULL AS reviewable,
                    coalesce(nullif(trim(w.title),''),(
                        SELECT nullif(trim(s.title),'') FROM agent_work_roots r JOIN sessions s ON s.session_key=r.session_id
                        WHERE r.work_id=w.work_id ORDER BY s.created_at DESC LIMIT 1)) AS title
             FROM agent_work w LEFT JOIN agent_operations origin ON origin.operation_id=w.request_id AND origin.purpose='request'
             WHERE w.owner_id=? AND origin.sender IS ?
               AND (origin.state IS NOT 'admitted' OR origin.operation_id=?)
             ORDER BY (w.request_id=?3) DESC,w.updated_at DESC,w.work_id LIMIT ?4",
        ).bind(agent).bind(ancestors.first()).bind(request).bind(RECENT_WORK_LIMIT as i64).fetch_all(&self.pool).await.map_err(database_error)?;
        Ok(Collaboration {
            question_from: None,
            peers,
            ancestors,
            recent,
        })
    }

    pub async fn pending_agent_deliveries(
        &self,
        after: Option<(i64, &str)>,
    ) -> TalosResult<Vec<(i64, String, i64)>> {
        let (offset, id) = after.unwrap_or((0, ""));
        sqlx::query_as(
            "SELECT o.source_offset,o.operation_id,o.revision FROM agent_operations o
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
        sqlx::query_as("SELECT * FROM eligible_agent_deliveries WHERE operation_id=?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(database_error)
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
            "UPDATE agent_operations AS o SET state='admitted',admitted_turn=?,
             brief=CASE WHEN purpose IN ('request','clarification','answer') THEN brief ELSE '' END,file_ids=NULL
             WHERE operation_id=? AND request_id=? AND sender=? AND revision=? AND state='pending'
               AND target_session=? AND target_generation=? AND recipient=?
               AND EXISTS(SELECT 1 FROM eligible_agent_deliveries d WHERE d.operation_id=o.operation_id)",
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
    pub async fn skip_agent_decision(
        &self,
        session: &str,
        turn: &str,
        offset: i64,
    ) -> TalosResult<bool> {
        // Compaction has a terminal journal event for usage accounting but no
        // assistant decision or Work result. Never interpret its checkpoint.
        sqlx::query_scalar(
            "SELECT primary_legacy_offset>=? OR EXISTS(
            SELECT 1 FROM turn_admissions a WHERE a.session_id=s.session_key
              AND a.generation=s.generation AND a.turn_id=?
              AND json_extract(a.request_json,'$.type')='compaction')
            FROM sessions s WHERE s.session_key=?",
        )
        .bind(offset)
        .bind(turn)
        .bind(session)
        .fetch_one(&self.pool)
        .await
        .map_err(database_error)
    }
}

#[cfg(test)]
mod tests;
