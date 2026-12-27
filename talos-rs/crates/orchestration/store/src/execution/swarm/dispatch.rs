//! Owner-started Swarms run one reservation at a time. Recheck the same
//! eligibility under the journal writer lock that commits Turn admission.
use super::control::{conflict, snapshot};
use super::lifecycle::revoke;
use super::*;
use agent_protocol::{AgentExecutionCommand, AgentRunCheckpoint};
use talos_agent_api::{
    AgentAssistantTextPhase, AgentEvent, AgentEventPayload, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus, AgentStopReason, AgentTurnRef,
};
use talos_types::swarm::{MemberState, TaskStatus, MAX_BODY_BYTES};

fn ready(task: &TaskSnapshot) -> Option<&Reservation> {
    if task.status != TaskStatus::Active
        || task
            .progress
            .iter()
            .any(|m| matches!(m.state, MemberState::Running | MemberState::Failed))
    {
        return None;
    }
    let has_state = |id: &str, state| {
        task.progress
            .iter()
            .any(|m| m.member_id == id && m.state == state)
    };
    task.plan.members.iter().find_map(|member| {
        if has_state(&member.member_id, MemberState::Pending)
            && member
                .depends_on
                .iter()
                .all(|id| has_state(id, MemberState::Completed))
        {
            task.reservations
                .iter()
                .find(|r| r.member_id == member.member_id)
        } else {
            None
        }
    })
}

impl SqliteExecutionStore {
    /// Internal recovery inventory. Always recheck ownership before dispatch.
    pub async fn active_swarm_tasks(&self) -> TalosResult<Vec<(SwarmOwner, String)>> {
        let rows: Vec<(String, String, String, String)> = sqlx::query_as(
            "SELECT account_id,computer_id,source_id,task_id FROM swarm_tasks
             WHERE status='active' ORDER BY rowid",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(rows
            .into_iter()
            .map(|(account_id, computer_id, session_id, task)| {
                (
                    SwarmOwner {
                        account_id,
                        computer_id,
                        session_id,
                    },
                    task,
                )
            })
            .collect())
    }

    /// Read the next assignment and its evidence from one revision. Admission
    /// rechecks authority after the host prepares the execution context.
    pub async fn next_swarm_dispatch(
        &self,
        owner: &SwarmOwner,
        task: &str,
    ) -> TalosResult<Option<SwarmDispatch>> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = check_owner(&mut tx, owner, false).await?;
        let current = snapshot(&mut tx, owner, generation, task).await?;
        let Some(reservation) = ready(&current).cloned() else {
            tx.commit().await.map_err(database_error)?;
            return Ok(None);
        };
        let rows: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT seq,sender,body FROM swarm_board_posts WHERE task_id=?
             AND objective_revision=? AND plan_revision=? ORDER BY seq",
        )
        .bind(task)
        .bind(number(current.revision.objective_revision)?)
        .bind(number(current.revision.plan_revision)?)
        .fetch_all(&mut *tx)
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(Some(SwarmDispatch {
            task: current,
            reservation,
            evidence: rows
                .into_iter()
                .map(|(seq, sender, body)| BoardPost {
                    seq: seq as u64,
                    sender,
                    body,
                })
                .collect(),
        }))
    }

    /// An ambiguous launch error can race a committed admission. Never
    /// overwrite a running or successful Turn, even on a duplicate request.
    pub async fn fail_swarm_reservation(
        &self,
        owner: &SwarmOwner,
        task: &str,
        reservation: &Reservation,
    ) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = check_owner(&mut tx, owner, false).await?;
        let current = snapshot(&mut tx, owner, generation, task).await?;
        if current.status == TaskStatus::Failed {
            let replay = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM swarm_assignments
              WHERE task_id=? AND assignment_id=? AND member_id=? AND state='failed')",
            )
            .bind(task)
            .bind(&reservation.assignment_id)
            .bind(&reservation.member_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(database_error)?;
            require(replay)?;
        } else {
            if ready(&current) != Some(reservation) {
                return Err(conflict());
            }
            sqlx::query(
                "UPDATE swarm_assignments SET state='failed' WHERE task_id=? AND assignment_id=?",
            )
            .bind(task)
            .bind(&reservation.assignment_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
            finish_task(&mut tx, task, false).await?;
        }
        tx.commit().await.map_err(database_error)
    }

    pub(in crate::execution) async fn admit_swarm_turn(
        tx: &mut Tx<'_>,
        identity: &AgentTurnRef,
        command: &AgentExecutionCommand,
    ) -> TalosResult<()> {
        Self::check_swarm_admission(tx, &identity.session_id).await?;
        type Target = (String, String, String, String, String, String);
        let row: Option<Target> = sqlx::query_as(
            "SELECT t.account_id,t.computer_id,t.source_id,t.task_id,a.assignment_id,a.state
             FROM swarm_private_roots r JOIN swarm_assignments a USING(task_id,assignment_id,session_id)
             JOIN swarm_tasks t USING(task_id)
             WHERE r.session_id=?",
        ).bind(&identity.session_id).fetch_optional(&mut **tx).await.map_err(database_error)?;
        let Some((account_id, computer_id, session_id, task, assignment, state)) = row else {
            return Ok(());
        };
        require(identity.turn_id == assignment)?;
        let owner = SwarmOwner {
            account_id,
            computer_id,
            session_id,
        };
        let generation = check_owner(tx, &owner, false).await?;
        if let AgentExecutionCommand::Input { params } = command {
            return require(
                state == "running"
                    && &params.identity == identity
                    && params.session_input.is_none()
                    && params.bound_agent_id.is_none(),
            );
        }
        require(matches!(command, AgentExecutionCommand::Run { params }
            if params.context.turn_id == assignment && params.context.session.session_id == identity.session_id
            && matches!(params.intent, agent_protocol::AgentRunIntent::Start)
            && params.automation_origin.is_none() && params.session_input.is_none()
            && params.context.session.bound_agent_id.is_none() && params.context.session.definition.is_none()
            && matches!(params.context.tree_identity, talos_types::SessionTreeIdentity::Primary)))?;
        let current = snapshot(tx, &owner, generation, &task).await?;
        require(ready(&current).is_some_and(|r| r.assignment_id == assignment))?;
        let result = sqlx::query(
            "UPDATE swarm_assignments SET state='running'
              WHERE task_id=? AND assignment_id=? AND state='pending' AND revoked=0",
        )
        .bind(task)
        .bind(assignment)
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
        require(result.rows_affected() == 1)
    }

    pub(in crate::execution) async fn settle_swarm_turn(
        tx: &mut Tx<'_>,
        last: &AgentEvent,
        offset: i64,
        checkpoint: &AgentRunCheckpoint,
    ) -> TalosResult<()> {
        let id = &last.identity.session_id;
        // The private consumer is the board transaction, never public delivery.
        // Leave failed accounting attempts unsettled for the ordinary sweep.
        let private = sqlx::query("UPDATE sessions SET delivered_offset=?
            WHERE session_key=? AND EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=?)")
            .bind(offset).bind(id).bind(id).execute(&mut **tx).await.map_err(database_error)?;
        if private.rows_affected() == 0 {
            return Ok(());
        }
        sqlx::query("UPDATE execution_events SET settled=1
            WHERE session_id=? AND generation=(SELECT generation FROM sessions WHERE session_key=?)
              AND event_offset<=? AND settlement_json IS NOT NULL AND settled=0 AND usage_pending=0")
            .bind(id).bind(id).bind(offset).execute(&mut **tx).await.map_err(database_error)?;
        let assignment = &last.identity.turn_id;
        let result = final_answer(checkpoint, assignment).and_then(member_result);
        let success = result.as_ref().is_some_and(|r| r.completed)
            && matches!(&last.payload, AgentEventPayload::TurnCompleted(result) if result.stop_reason == AgentStopReason::EndTurn);
        let task: Option<String> = sqlx::query_scalar(
            "UPDATE swarm_assignments SET state=?,revoked=1
             WHERE session_id=? AND assignment_id=? AND state='running' AND revoked=0
               AND EXISTS (SELECT 1 FROM swarm_tasks t JOIN sessions s ON s.session_key=t.source_id
                 WHERE t.task_id=swarm_assignments.task_id AND t.status='active'
                   AND t.objective_revision=swarm_assignments.objective_revision AND t.plan_revision=swarm_assignments.plan_revision
                   AND s.generation=t.source_generation AND s.user_id=t.account_id AND s.retired=0)
             RETURNING task_id",
        )
        .bind(if success { "completed" } else { "failed" })
        .bind(id)
        .bind(assignment)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?;
        let Some(task) = task else {
            return Self::settle_swarm_member(tx, id).await;
        };
        // Only the final answer crosses this boundary, never reasoning or tool output.
        let body = result
            .as_ref()
            .map_or("No valid member result was received.", |r| {
                r.evidence.trim()
            });
        sqlx::query("INSERT INTO swarm_board_posts(task_id,seq,objective_revision,plan_revision,sender,assignment_id,body)
            SELECT task_id,(SELECT COALESCE(MAX(seq),0)+1 FROM swarm_board_posts WHERE task_id=?),
                   objective_revision,plan_revision,'member/'||member_id,assignment_id,?
            FROM swarm_assignments WHERE task_id=? AND assignment_id=?")
            .bind(&task).bind(body).bind(&task).bind(assignment)
            .execute(&mut **tx).await.map_err(database_error)?;
        finish_task(tx, &task, success).await
    }
}

async fn finish_task(tx: &mut Tx<'_>, task: &str, success: bool) -> TalosResult<()> {
    let result = sqlx::query("UPDATE swarm_tasks SET status=? WHERE task_id=? AND status='active'
        AND (? OR NOT EXISTS(SELECT 1 FROM swarm_assignments a WHERE a.task_id=swarm_tasks.task_id
            AND a.objective_revision=swarm_tasks.objective_revision AND a.plan_revision=swarm_tasks.plan_revision
            AND a.state!='completed'))")
        .bind(if success {"completed"} else {"failed"}).bind(task).bind(!success)
        .execute(&mut **tx).await.map_err(database_error)?;
    if result.rows_affected() == 1 {
        revoke(tx, task).await
    } else {
        SqliteExecutionStore::drain_revoked(tx, task).await
    }
}

fn final_answer<'a>(checkpoint: &'a AgentRunCheckpoint, turn: &str) -> Option<&'a str> {
    checkpoint
        .messages
        .iter()
        .rev()
        .filter(|m| {
            m.turn_id == turn
                && m.role == AgentMessageRole::Agent
                && m.status == AgentMessageStatus::Completed
        })
        .flat_map(|m| m.blocks.iter().rev())
        .find_map(|block| match &block.content {
            AgentMessageBlockContent::AssistantText(text)
                if block.status == AgentMessageBlockStatus::Completed
                    && text.phase == AgentAssistantTextPhase::FinalAnswer
                    && !text.text.trim().is_empty() =>
            {
                Some(text.text.as_str())
            }
            _ => None,
        })
}

impl SqliteExecutionStore {
    /// Repair older unacknowledged terminal journals and retry pending usage.
    /// Never deliver a private event to the public timeline or its consumers.
    pub async fn reconcile_swarm_delivery(
        &self,
        scope: &agent_protocol::AgentSessionContext,
        generation: u64,
    ) -> TalosResult<()> {
        use crate::timeline::{DeliveryRead, DeliveryWrite};
        let through: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(e.event_offset) FROM execution_events e
             JOIN sessions s ON s.session_key=e.session_id AND s.generation=e.generation
             WHERE e.session_id=? AND e.generation=? AND s.active_turn_id IS NULL
               AND json_extract(e.settlement_json,'$.type')='finished'
               AND EXISTS(SELECT 1 FROM swarm_private_sessions WHERE session_id=s.session_key)",
        )
        .bind(&scope.session_id)
        .bind(number(generation)?)
        .fetch_one(&self.pool)
        .await
        .map_err(database_error)?;
        let Some(through) = through else {
            return Ok(());
        };
        self.update_delivery(
            scope,
            generation,
            DeliveryWrite::Acknowledge { after: 0, through },
        )
        .await?;
        let pending = self
            .read_delivery(scope, generation, DeliveryRead::Pending)
            .await?;
        for effect in pending.pending {
            self.update_delivery(
                scope,
                generation,
                DeliveryWrite::Settle {
                    offset: effect.cursor.offset,
                },
            )
            .await?;
        }
        Ok(())
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MemberResult {
    completed: bool,
    evidence: String,
}

// Parse only the admitted member's own terminal payload. No board text,
// partial output or other Turn may drive the state machine.
fn member_result(text: &str) -> Option<MemberResult> {
    if text.len() > MAX_BODY_BYTES * 2 {
        return None;
    }
    let result: MemberResult = serde_json::from_str(text).ok()?;
    (!result.evidence.trim().is_empty()
        && result.evidence.len() <= MAX_BODY_BYTES
        && !result.evidence.contains('\0'))
    .then_some(result)
}

#[test]
fn only_explicit_bounded_member_results_can_succeed() {
    for invalid in [
        "",
        "Completed.",
        r#"{"completed":true,"evidence":" "}"#,
        r#"{"completed":true,"evidence":"ok","action":"confirm"}"#,
    ] {
        assert!(member_result(invalid).is_none());
    }
    assert!(
        !member_result(r#"{"completed":false,"evidence":"tests failed"}"#)
            .unwrap()
            .completed
    );
}
