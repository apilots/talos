//! Only the two endpoints of a public handoff can inspect the shared messages.
//! Work briefs, tool results and decision JSON never enter this query.
use super::*;
use talos_types::AgentExchangeMessage;

impl SqliteExecutionStore {
    pub async fn agent_exchange(
        &self,
        primary: &str,
        request: &str,
    ) -> TalosResult<Vec<AgentExchangeMessage>> {
        let rows: Vec<(String,String,String)> = sqlx::query_as(
            "WITH visible AS (
               SELECT d.source_offset,r.agent_id FROM sessions s
               JOIN agent_session_roots r ON r.session_id=s.session_key
               JOIN execution_events e ON e.session_id=s.session_key AND e.generation=s.generation
               JOIN agent_decisions d ON d.source_offset=e.event_offset
               WHERE s.session_key=?1 AND s.kind='primary' AND d.request_id=?2
                 AND json_extract(d.public_outcome,'$.kind') IN ('handoff','activity')
             ), branches AS (
               SELECT o.* FROM agent_operations o
               WHERE o.purpose='request' AND o.admitted_turn IS NOT NULL
                 AND (o.source_offset IN (SELECT source_offset FROM visible)
                     OR (o.operation_id=?2 AND o.recipient IN (SELECT agent_id FROM visible)
                         AND o.target_session=?1))
             ), messages AS (
               SELECT sender,recipient,CASE WHEN review_work_id IS NULL THEN brief
                  ELSE json_extract(brief,'$.text') END AS body,source_offset AS seq,0 AS reply FROM branches
               UNION ALL
               SELECT sender,recipient,brief,source_offset,0 FROM agent_operations
                 WHERE request_id IN (SELECT operation_id FROM branches)
                   AND ((purpose IN ('clarification','answer') AND admitted_turn IS NOT NULL)
                        OR (purpose='update' AND state='completed'))
               UNION ALL
               SELECT recipient,sender,result,COALESCE(
                   (SELECT MAX(d.source_offset) FROM agent_decisions d WHERE d.request_id=b.operation_id),
                   b.source_offset),1 FROM branches b WHERE state IN ('completed','failed')
             )
             SELECT sender,recipient,body FROM messages WHERE body<>'' ORDER BY seq,reply"
        ).bind(primary).bind(request).fetch_all(&self.pool).await.map_err(database_error)?;
        Ok(rows
            .into_iter()
            .map(|(sender, recipient, text)| AgentExchangeMessage {
                sender,
                recipient,
                text,
            })
            .collect())
    }
}
