//! User controls and member reservations share the task's SQLite transaction.
use super::lifecycle::{cancel, revoke, running};
use super::*;
use crate::execution::{decode, encode};
use sha2::{Digest, Sha256};
use talos_types::swarm::{
    MemberProgress, OwnerAction, PlanDecision, Reservation, SwarmOwner, SwarmPlan, TaskSnapshot,
    TaskStatus,
};
use uuid::Uuid;

pub(super) fn validate_request_id(id: &str) -> TalosResult<()> {
    if id.is_empty() || id.len() > 128 || id.trim() != id || id.contains(char::is_control) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Invalid Swarm request ID.",
        ));
    }
    Ok(())
}

pub(super) fn conflict() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Swarm state changed. Refresh the task before continuing.",
    )
}

// Reserve the writer and check the live source before returning even an old receipt.
pub(super) async fn check_owner(
    tx: &mut Tx<'_>,
    owner: &SwarmOwner,
    maintenance: bool,
) -> TalosResult<i64> {
    require(!matches!(
        owner.account_id.as_str(),
        "" | "anonymous" | talos_types::LOCAL_COMPUTER_ID
    ))?;
    let generation = sqlx::query_scalar(
        "UPDATE sessions SET generation=generation WHERE session_key=? AND user_id=?
         AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=sessions.session_key)
         RETURNING generation",
    )
    .bind(&owner.session_id)
    .bind(&owner.account_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?
    .ok_or_else(TalosError::authorization_denied)?;
    root(
        tx,
        &owner.account_id,
        &owner.session_id,
        generation,
        None,
        maintenance,
    )
    .await?;
    Ok(generation)
}

pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    owner: &SwarmOwner,
    generation: i64,
    task: &str,
) -> TalosResult<TaskSnapshot> {
    type SnapshotRow = (String, i64, i64, String, Option<String>, i64);
    let row: SnapshotRow = sqlx::query_as(
        "SELECT objective,objective_revision,plan_revision,json_quote(status),plan_json,
                COALESCE((SELECT MAX(seq) FROM swarm_board_posts WHERE task_id=t.task_id),0)
         FROM swarm_tasks t WHERE task_id=? AND source_id=? AND account_id=? AND computer_id=? AND source_generation=?",
    )
    .bind(task)
    .bind(&owner.session_id)
    .bind(&owner.account_id)
    .bind(&owner.computer_id)
    .bind(generation)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?
    .ok_or_else(TalosError::authorization_denied)?;
    let (objective, objective_revision, plan_revision, status, plan, latest) = row;
    let rows: Vec<(String, String, String, bool)> = sqlx::query_as(
        "SELECT member_id, assignment_id, json_quote(state), revoked FROM swarm_assignments WHERE task_id=?
         AND objective_revision=? AND plan_revision=?
         AND (revoked=0 OR state IN ('completed','failed')) ORDER BY member_id",
    )
    .bind(task)
    .bind(objective_revision)
    .bind(plan_revision)
    .fetch_all(&mut **tx)
    .await
    .map_err(database_error)?;
    Ok(TaskSnapshot {
        task_id: task.to_owned(),
        objective,
        revision: Revision {
            objective_revision: objective_revision as u64,
            plan_revision: plan_revision as u64,
        },
        status: decode(&status)?,
        plan: plan.as_deref().map(decode).transpose()?,
        // A revoked, unfinished reservation has no active execution to project.
        progress: rows
            .iter()
            .map(|(id, _, state, _)| {
                Ok(MemberProgress {
                    member_id: id.clone(),
                    state: decode(state)?,
                })
            })
            .collect::<TalosResult<_>>()?,
        reservations: rows
            .into_iter()
            .filter(|row| !row.3)
            .map(|(member_id, assignment_id, _, _)| Reservation {
                member_id,
                assignment_id,
            })
            .collect(),
        latest_seq: latest as u64,
    })
}

async fn apply(tx: &mut Tx<'_>, current: &TaskSnapshot, action: &OwnerAction) -> TalosResult<()> {
    use TaskStatus::*;
    let task = &current.task_id;
    match (current.status, action) {
        (Planning | PendingConfirmation | Active, OwnerAction::Edit(plan)) => {
            if running(tx, task).await? {
                return Err(conflict());
            }
            revoke(tx, task).await?;
            let revision = current
                .revision
                .plan_revision
                .checked_add(1)
                .ok_or_else(conflict)?;
            sqlx::query(
                "UPDATE swarm_tasks SET status='pendingConfirmation', plan_json=?, plan_revision=? WHERE task_id=?",
            )
            .bind(encode(plan)?)
            .bind(number(revision)?)
            .bind(task)
            .execute(&mut **tx)
            .await
            .map_err(database_error)?;
        }
        (PendingConfirmation, OwnerAction::Confirm) => {
            // A second owner-started plan must not write the same source
            // while another assignment is running or draining cancellation.
            let busy: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM swarm_tasks t JOIN swarm_tasks other
                 ON t.source_id=other.source_id AND t.source_generation=other.source_generation
                 WHERE t.task_id=? AND t.start_request_id IS NOT NULL
                 AND other.status IN ('active','cancelling') AND other.start_request_id IS NOT NULL)"
            ).bind(task).fetch_one(&mut **tx).await.map_err(database_error)?;
            if busy {
                return Err(conflict());
            }
            let plan = current.plan.as_ref().ok_or_else(conflict)?;
            for member in &plan.members {
                sqlx::query(
                    "INSERT INTO swarm_assignments(task_id,member_id,assignment_id,generation,objective_revision,plan_revision)
                             VALUES(?,?,?,0,?,?)",
                )
                .bind(task)
                .bind(&member.member_id)
                .bind(Uuid::now_v7().to_string())
                .bind(number(current.revision.objective_revision)?)
                .bind(number(current.revision.plan_revision)?)
                .execute(&mut **tx)
                .await
                .map_err(database_error)?;
            }
            sqlx::query("UPDATE swarm_tasks SET status='active' WHERE task_id=?")
                .bind(task)
                .execute(&mut **tx)
                .await
                .map_err(database_error)?;
        }
        (PendingConfirmation, OwnerAction::Reject)
        | (Planning | PendingConfirmation | Active | Cancelling, OwnerAction::Cancel) => {
            cancel(tx, task).await?;
        }
        _ => return Err(conflict()),
    }
    Ok(())
}

impl SqliteExecutionStore {
    pub async fn swarm_snapshot(
        &self,
        owner: &SwarmOwner,
        task: &str,
    ) -> TalosResult<TaskSnapshot> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = check_owner(&mut tx, owner, true).await?;
        let result = snapshot(&mut tx, owner, generation, task).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(result)
    }

    pub async fn swarm_owner_board(
        &self,
        owner: &SwarmOwner,
        task: &str,
        page: BoardPageRequest,
    ) -> TalosResult<BoardPage> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = check_owner(&mut tx, owner, true).await?;
        let task = snapshot(&mut tx, owner, generation, task).await?;
        BoardRequest::Read(page.clone()).validate(&task.revision)?;
        let result = read(&mut tx, &task.task_id, number(task.latest_seq)?, page).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(result)
    }

    /// Service validates the domain plan before submitting this coordinator-only operation.
    pub async fn propose_swarm_plan(
        &self,
        scope: &RoleScope,
        request_id: &str,
        plan: SwarmPlan,
    ) -> TalosResult<TaskSnapshot> {
        require(scope.role == Role::Coordinator)?;
        let owner = SwarmOwner {
            account_id: scope.account_id.clone(),
            computer_id: scope.computer_id.clone(),
            session_id: scope.session_id.clone(),
        };
        let decision = PlanDecision {
            task_id: scope.task_id.clone(),
            client_request_id: request_id.to_owned(),
            expected_revision: scope.revision.clone(),
            action: OwnerAction::Edit(plan),
        };
        self.decide(&owner, &decision, Some(scope)).await
    }

    /// Service must authenticate the owner and validate any plan edit.
    pub async fn decide_swarm_plan(
        &self,
        owner: &SwarmOwner,
        decision: &PlanDecision,
    ) -> TalosResult<TaskSnapshot> {
        self.decide(owner, decision, None).await
    }

    async fn decide(
        &self,
        owner: &SwarmOwner,
        decision: &PlanDecision,
        coordinator: Option<&RoleScope>,
    ) -> TalosResult<TaskSnapshot> {
        let id = &decision.client_request_id;
        validate_request_id(id)?;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = check_owner(
            &mut tx,
            owner,
            matches!(decision.action, OwnerAction::Reject | OwnerAction::Cancel),
        )
        .await?;
        let task = &decision.task_id;
        let current = snapshot(&mut tx, owner, generation, task).await?;
        let caller = if let Some(scope) = coordinator {
            self.authorize(&mut tx, scope).await?;
            "coordinator"
        } else {
            "owner"
        };
        let operation = match decision.action {
            OwnerAction::Edit(_) => "edit",
            OwnerAction::Confirm => "confirm",
            OwnerAction::Cancel => "cancel",
            OwnerAction::Reject => "reject",
        };
        let digest = Sha256::digest(encode(decision)?.as_bytes()).to_vec();
        let previous: Option<(Vec<u8>, String)> = sqlx::query_as(
            "SELECT request_hash,receipt FROM swarm_commands WHERE task_id=? AND caller=? AND operation=? AND request_id=?",
        )
        .bind(task)
        .bind(caller)
        .bind(operation)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?;
        if let Some((original, receipt)) = previous {
            if original != digest {
                return Err(TalosError::new(
                    ErrorCode::IdempotencyConflict,
                    "This request ID identifies a different Swarm decision.",
                ));
            }
            tx.commit().await.map_err(database_error)?;
            return decode(&receipt);
        }
        if current.revision != decision.expected_revision {
            return Err(conflict());
        }
        apply(&mut tx, &current, &decision.action).await?;
        let result = snapshot(&mut tx, owner, generation, task).await?;
        sqlx::query(
            "INSERT INTO swarm_commands(task_id,caller,operation,request_id,request_hash,receipt) VALUES(?,?,?,?,?,?)",
        )
        .bind(task)
        .bind(caller)
        .bind(operation)
        .bind(id)
        .bind(digest)
        .bind(encode(&result)?)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(result)
    }
}

impl SqliteExecutionStore {
    /// Reserve a fresh private root before admission. Never adopt an existing Session.
    /// A missing previously provisioned root is not a request to recreate it.
    pub async fn provision_swarm_member(
        &self,
        owner: &SwarmOwner,
        task: &str,
        revision: &Revision,
        reservation: &Reservation,
        provider: AgentProviderKind,
    ) -> TalosResult<String> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = check_owner(&mut tx, owner, false).await?;
        let current = snapshot(&mut tx, owner, generation, task).await?;
        if current.status != TaskStatus::Active || &current.revision != revision {
            return Err(conflict());
        }
        require(current.reservations.contains(reservation))?;
        let (allocated, existing): (bool, Option<String>) = sqlx::query_as(
            "SELECT a.provisioned,s.session_key FROM swarm_assignments a
             LEFT JOIN swarm_private_roots r USING (task_id,assignment_id,session_id)
             LEFT JOIN sessions s ON s.session_key=r.session_id AND s.generation=a.generation
                AND s.user_id=? AND s.provider_kind=? AND s.retired=0 AND s.read_only=0
             WHERE a.task_id=? AND a.assignment_id=?",
        )
        .bind(&owner.account_id)
        .bind(provider.as_str())
        .bind(task)
        .bind(&reservation.assignment_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;
        if allocated {
            let session = existing.ok_or_else(TalosError::authorization_denied)?;
            tx.commit().await.map_err(database_error)?;
            return Ok(session);
        }
        let id = Uuid::now_v7().to_string();
        sqlx::query(
            "INSERT INTO sessions(session_key,user_id,provider_kind,workspace_id,created_at)
            SELECT ?,user_id,?,workspace_id,? FROM sessions WHERE session_key=?",
        )
        .bind(&id)
        .bind(provider.as_str())
        .bind(chrono::Utc::now().timestamp_millis())
        .bind(&owner.session_id)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        sqlx::query(
            "INSERT INTO swarm_private_roots(session_id,task_id,assignment_id) VALUES(?,?,?)",
        )
        .bind(&id)
        .bind(task)
        .bind(&reservation.assignment_id)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        sqlx::query(
            "UPDATE swarm_assignments SET session_id=?, provisioned=1 WHERE task_id=? AND assignment_id=?",
        )
        .bind(&id)
        .bind(task)
        .bind(&reservation.assignment_id)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(id)
    }
}

impl SqliteExecutionStore {
    /// Resolve only revoked executions in the exact cancelled revision. A replay
    /// may retry interruption, but cannot target a replacement or another task.
    pub async fn swarm_pending_interrupts(
        &self,
        owner: &SwarmOwner,
        task: &str,
        revision: &Revision,
    ) -> TalosResult<Vec<agent_protocol::AgentInterruptParams>> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = check_owner(&mut tx, owner, true).await?;
        let current = snapshot(&mut tx, owner, generation, task).await?;
        if current.status != TaskStatus::Cancelling || &current.revision != revision {
            return Ok(vec![]);
        }
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT DISTINCT s.session_key,s.active_turn_id,s.binding_json
             FROM swarm_private_sessions p JOIN swarm_assignments a USING(task_id,assignment_id)
             JOIN sessions s ON p.session_id=s.session_key
             WHERE p.task_id=? AND a.revoked=1 AND a.objective_revision=? AND a.plan_revision=?
               AND s.active_turn_id IS NOT NULL AND s.user_id=?",
        )
        .bind(task)
        .bind(number(revision.objective_revision)?)
        .bind(number(revision.plan_revision)?)
        .bind(&owner.account_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        rows.into_iter()
            .map(|(session, turn, binding)| {
                let context: agent_protocol::AgentSessionContext = decode(&binding)?;
                require(
                    context.session_id == session
                        && context.workspace.user_id == owner.account_id
                        && context.bound_agent_id.is_none(),
                )?;
                Ok(agent_protocol::AgentInterruptParams {
                    provider_kind: context.provider_kind,
                    bound_agent_id: None,
                    identity: talos_agent_api::AgentTurnRef::new(session, turn),
                })
            })
            .collect()
    }
}
