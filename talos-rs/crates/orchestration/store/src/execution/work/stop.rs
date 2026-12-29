//! Close only the authenticated request or one of its public branches. Journal
//! admission and cancellation use the same writer, including on an idle Primary.
use super::*;
use talos_agent_api::AgentTurnRef;
use talos_types::AgentDelegation;

// A peer's private execution and inherited roots are never independently addressable.
const PUBLIC_BRANCHES: &str = "
    FROM agent_operations o JOIN agent_decisions d USING(source_offset)
    JOIN execution_events e ON e.event_offset=d.source_offset
    JOIN sessions s ON s.session_key=e.session_id AND s.generation=e.generation
    JOIN agent_session_roots r ON r.session_id=s.session_key AND r.agent_id=o.sender
    WHERE s.session_key=? AND s.kind='primary' AND NOT s.retired AND r.writable
      AND o.purpose IN ('work','request') AND json_extract(d.public_outcome,'$.kind')='handoff'";

// Continue supersedes the operation before it can steer a waiting Turn. Until
// admission, only the current revision can still answer or stop that same Turn.
const OPERATION_TURN: &str = "COALESCE(o.admitted_turn, (
    SELECT prev.admitted_turn FROM agent_operations prev
    JOIN agent_work w ON w.work_id=o.work_id AND w.current_root=o.target_session
      AND w.revision=o.revision AND w.request_id=o.request_id
    WHERE o.purpose='work' AND o.state IN ('pending','stopped')
      AND prev.purpose='work' AND prev.work_id=o.work_id AND prev.revision<o.revision AND prev.state='replaced'
      AND prev.target_session=o.target_session AND prev.target_generation=o.target_generation
      AND prev.admitted_turn IS NOT NULL
    ORDER BY prev.revision DESC LIMIT 1
))";

impl SqliteExecutionStore {
    /// A crash between a Team move or Session clear and execution cleanup leaves the same
    /// durable marker for the normal recovery sweep.
    pub async fn close_detached_requests(&self) -> TalosResult<Vec<AgentTurnRef>> {
        let ids: Vec<String> =
            sqlx::query_scalar("SELECT operation_id FROM agent_operations WHERE state='detached'")
                .fetch_all(&self.pool)
                .await
                .map_err(database_error)?;
        let mut live = vec![];
        for id in ids {
            let mut tx = self.pool.begin().await.map_err(database_error)?;
            let row: Option<(i64, String)> = sqlx::query_as(
                "UPDATE agent_operations SET state='stopped'
                WHERE operation_id=? AND state='detached' RETURNING source_offset,sender",
            )
            .bind(&id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(database_error)?;
            if let Some((group, owner)) = row {
                live.extend(
                    stop_descendants(&mut tx, &id, Some(&id))
                        .await?
                        .unwrap_or_default(),
                );
                sqlx::query(
                    "UPDATE agent_operations SET state='failed',result='The task is no longer available.'
                    WHERE operation_id=?",
                )
                .bind(&id)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
                commit::join_group(&mut tx, group, &owner, chrono::Utc::now().timestamp()).await?;
            }
            tx.commit().await.map_err(database_error)?;
        }
        Ok(live)
    }

    // Take the SQLite writer before resolving scope, as in reserve_writer_binding.
    async fn stop_writer(&self, primary: &str) -> TalosResult<Transaction<'_, Sqlite>> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        sqlx::query("UPDATE sessions SET generation=generation WHERE session_key=?")
            .bind(primary)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        Ok(tx)
    }

    pub async fn agent_delegations(&self, primary: &str) -> TalosResult<DelegationSnapshot> {
        // A peer may issue several decisions for the same incoming request. Follow
        // only live edges from its current Primary, never siblings of a local Work.
        // Keep the live list and recent successes in one SQLite snapshot. A missing
        // branch alone could also mean cancellation, replacement or failure.
        type BranchRow = (
            String,
            String,
            String,
            bool,
            Option<String>,
            Option<i64>,
            bool,
        );
        let rows: Vec<BranchRow> =
            sqlx::query_as(&format!(
                "WITH RECURSIVE branches AS (
                    SELECT o.operation_id,d.request_id,o.recipient,o.state='pending' AS queued,
                           o.source_offset,s.user_id {PUBLIC_BRANCHES}
                     AND o.state IN ('pending','admitted')
                 ), completed AS (
                    SELECT o.operation_id,d.request_id,o.recipient,o.source_offset {PUBLIC_BRANCHES}
                     AND o.state='completed'
                    ORDER BY o.source_offset DESC,o.operation_id LIMIT 64
                 ), live AS NOT MATERIALIZED (
                    SELECT o.*,a.user_id,t.active_turn_id,t.kind FROM agent_operations o
                    JOIN agents a ON a.agent_id=o.sender AND NOT a.retired
                    JOIN agents b ON b.agent_id=o.recipient AND b.user_id=a.user_id
                      AND NOT b.retired AND (a.agent_id=b.agent_id OR a.team_id=b.team_id)
                    JOIN sessions t ON t.session_key=o.target_session AND t.generation=o.target_generation
                      AND t.user_id=a.user_id AND NOT t.retired AND t.binding_json IS NOT NULL
                    JOIN agent_session_roots r ON r.session_id=t.session_key AND r.agent_id=b.agent_id
                      AND r.kind=t.kind AND r.writable
                    WHERE o.state='admitted' OR (o.purpose='work' AND o.state='pending')
                 ), scope(branch,id) AS (
                    SELECT operation_id,operation_id FROM branches
                    UNION
                    SELECT q.branch,o.operation_id FROM scope q
                    JOIN live p ON p.operation_id=q.id AND p.purpose='request'
                    JOIN agent_decisions d ON d.request_id=p.operation_id
                    JOIN execution_events e ON e.event_offset=d.source_offset
                      AND e.session_id=p.target_session AND e.generation=p.target_generation
                    JOIN agent_operations o ON o.source_offset=d.source_offset AND o.sender=p.recipient
                      AND o.state IN ('admitted','pending') AND o.purpose IN ('request','work')
                 ), waiting AS (
                    SELECT q.branch,o.target_session,e.event_offset FROM scope q
                    JOIN live o ON o.operation_id=q.id AND o.purpose='work'
                    JOIN agent_work w ON w.work_id=o.work_id AND w.current_root=o.target_session
                      AND w.revision=o.revision AND w.request_id=o.request_id
                    JOIN turn_checkpoints c ON c.session_id=o.target_session AND c.generation=o.target_generation
                      AND c.turn_id=o.active_turn_id AND c.waiting_sequence=c.last_sequence
                      AND NOT c.cancellation_requested
                    JOIN execution_events e ON e.session_id=c.session_id AND e.generation=c.generation
                      AND e.turn_id=c.turn_id AND e.sequence=c.waiting_sequence
                    JOIN branches b ON b.operation_id=q.branch AND b.user_id=o.user_id
                    WHERE o.kind='work' AND o.active_turn_id={OPERATION_TURN}
                 )
                 SELECT operation_id,request_id,recipient,queued,target_session,event_offset,done FROM (
                    SELECT b.*,w.target_session,w.event_offset,0 AS done
                    FROM branches b LEFT JOIN waiting w ON w.branch=b.operation_id
                    UNION ALL
                    SELECT operation_id,request_id,recipient,0,source_offset,NULL,NULL,NULL,1 FROM completed
                 ) ORDER BY source_offset,operation_id,target_session"
            ))
            .bind(primary)
            .bind(primary)
            .fetch_all(&self.pool)
            .await
            .map_err(database_error)?;
        let mut branches = Vec::<AgentDelegation>::new();
        let mut completed_ids = Vec::new();
        for (id, request_id, agent_id, queued, session, offset, done) in rows {
            if done {
                completed_ids.push(id);
                continue;
            }
            if branches.last().is_none_or(|b| b.id != id) {
                branches.push(AgentDelegation {
                    id,
                    request_id,
                    agent_id,
                    queued,
                    waiting_session_ids: None,
                });
            }
            if let (Some(branch), Some(session), Some(offset)) =
                (branches.last_mut(), session, offset)
            {
                if self.waiting_user_action(&session, offset).await? {
                    branch
                        .waiting_session_ids
                        .get_or_insert_default()
                        .push(session);
                }
            }
        }
        Ok(DelegationSnapshot {
            items: branches,
            completed_ids,
        })
    }

    pub(super) async fn waiting_user_action(
        &self,
        session: &str,
        event_offset: i64,
    ) -> TalosResult<bool> {
        use super::super::turn::RecordRange;
        use talos_agent_api::{AgentEventPayload, AgentPendingInput};
        use talos_types::{UserActionParams, UserActionState};

        let _reader = self.session_gate(session)?.read_owned().await;
        let row: Option<(i64, i64, i64)> = sqlx::query_as(
            "SELECT e.generation,e.body_offset,e.body_bytes FROM sessions s
             JOIN execution_events e ON e.session_id=s.session_key AND e.generation=s.generation
               AND e.turn_id=s.active_turn_id AND e.event_offset=?
             JOIN turn_checkpoints c ON c.session_id=e.session_id AND c.generation=e.generation
               AND c.turn_id=e.turn_id AND c.waiting_sequence=e.sequence AND c.last_sequence=e.sequence
             WHERE s.session_key=? AND NOT s.retired AND NOT c.cancellation_requested
               AND json_extract(e.settlement_json,'$.type')='waitingForInput'",
        )
        .bind(event_offset)
        .bind(session)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let Some((generation, offset, bytes)) = row else {
            return Ok(false);
        };
        let event = self
            .read_turn_event(session, generation as u64, RecordRange { offset, bytes })
            .await?;
        let AgentEventPayload::WaitingForInput(AgentPendingInput::UserAction { action }) =
            event.payload
        else {
            return Ok(false);
        };
        Ok(action.state == UserActionState::Pending
            && matches!(
                action.params,
                UserActionParams::Question(_)
                    | UserActionParams::Form(_)
                    | UserActionParams::SandboxApproval(_)
                    | UserActionParams::ExternalPermission(_)
            ))
    }

    pub async fn stop_agent_branch(
        &self,
        primary: &str,
        id: &str,
    ) -> TalosResult<Vec<AgentTurnRef>> {
        let mut tx = self.stop_writer(primary).await?;
        let (group, owner, request, stopped): (i64, String, String, bool) =
            sqlx::query_as(&format!(
                "SELECT o.source_offset,o.sender,d.request_id,o.state='stopped' {PUBLIC_BRANCHES}
             AND o.operation_id=? AND o.state IN ('pending','admitted','stopped')"
            ))
            .bind(primary)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(database_error)?
            .ok_or_else(TalosError::authorization_denied)?;
        let live = stop_descendants(&mut tx, id, Some(id)).await?;
        if !stopped {
            // The last cancellation is also a join boundary. Keep successful
            // siblings, but never wake a Primary when every branch was stopped.
            let (active, finished): (bool, bool) = sqlx::query_as(
                "SELECT max(state IN ('pending','admitted','detached')),max(state IN ('completed','failed'))
                 FROM agent_operations WHERE source_offset=? AND purpose IN ('work','request')",
            )
            .bind(group)
            .fetch_one(&mut *tx)
            .await
            .map_err(database_error)?;
            if !active {
                if finished {
                    commit::join_group(&mut tx, group, &owner, chrono::Utc::now().timestamp())
                        .await?;
                } else {
                    super::super::automation::stop_request(&mut tx, primary, &request).await?;
                }
            }
        }
        tx.commit().await.map_err(database_error)?;
        Ok(live.unwrap_or_default())
    }

    pub async fn stop_agent_request(
        &self,
        primary: &str,
        request: &str,
    ) -> TalosResult<Option<Vec<AgentTurnRef>>> {
        let mut tx = self.stop_writer(primary).await?;
        let owned: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM agent_decisions d
                JOIN execution_events e ON e.event_offset=d.source_offset
                JOIN sessions s ON s.session_key=e.session_id AND s.generation=e.generation
                WHERE s.session_key=? AND s.kind='primary' AND e.turn_id=? AND d.request_id=e.turn_id)")
            .bind(primary).bind(request).fetch_one(&mut *tx).await.map_err(database_error)?;
        if !owned {
            return Ok(None);
        }
        let live = stop_descendants(&mut tx, request, None).await?;
        if live.is_some() {
            super::super::automation::stop_request(&mut tx, primary, request).await?;
        }
        tx.commit().await.map_err(database_error)?;
        Ok(live)
    }
}

// A peer request ID is the operation ID. For local Work only the selected
// operation matches, never the shared request ID of sibling Work.
async fn stop_descendants(
    tx: &mut Transaction<'_, Sqlite>,
    root: &str,
    branch: Option<&str>,
) -> TalosResult<Option<Vec<AgentTurnRef>>> {
    let stopped: Vec<String> = sqlx::query_scalar(
        "WITH RECURSIVE scope(id) AS (
            SELECT ?
            UNION
            SELECT o.operation_id FROM scope q
            JOIN agent_decisions d ON d.request_id=q.id
            JOIN agent_operations o USING(source_offset)
            WHERE o.purpose='request'
        )
        UPDATE agent_operations SET state='stopped',brief=CASE WHEN admitted_turn IS NOT NULL AND purpose IN ('request','answer','clarification') THEN brief ELSE '' END
         WHERE state IN ('pending','admitted','stopped','detached')
           AND (operation_id=? OR request_id IN (SELECT id FROM scope) OR source_offset IN
             (SELECT source_offset FROM agent_decisions WHERE request_id IN (SELECT id FROM scope)))
        RETURNING operation_id",
    )
    .bind(root)
    .bind(branch)
    .fetch_all(&mut **tx)
    .await
    .map_err(database_error)?;
    if stopped.is_empty() {
        return Ok(None);
    }
    let mut live = vec![];
    for id in stopped {
        let active: Option<(String, String)> = sqlx::query_as(&format!(
            "SELECT s.session_key,s.active_turn_id FROM agent_operations o
             JOIN sessions s ON s.session_key=o.target_session AND s.generation=o.target_generation
             WHERE o.operation_id=? AND s.active_turn_id={OPERATION_TURN}
               AND NOT EXISTS(SELECT 1 FROM agent_operations a WHERE a.target_session=s.session_key
                 AND a.target_generation=s.generation AND a.admitted_turn=s.active_turn_id AND a.state='admitted')"
        ))
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?;
        let Some((session, turn)) = active else {
            continue;
        };
        let identity = AgentTurnRef::new(session, turn);
        if !live.contains(&identity) {
            live.push(identity);
        }
    }
    Ok(Some(live))
}
