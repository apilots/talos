//! Session-scoped entry and review receipts.
use super::control::{check_owner, snapshot, validate_request_id};
use super::*;
use crate::execution::{decode, encode};
use sha2::{Digest, Sha256};
use talos_types::swarm::{SwarmOwner, SwarmPlan, TaskSnapshot};
use uuid::Uuid;

impl SqliteExecutionStore {
    /// Feed the next member only terminal evidence from this confirmed
    /// revision. Owner board pagination also includes historical revisions.
    pub async fn swarm_evidence(
        &self,
        owner: &SwarmOwner,
        task: &str,
        revision: &Revision,
    ) -> TalosResult<Vec<BoardPost>> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = check_owner(&mut tx, owner, false).await?;
        let current = snapshot(&mut tx, owner, generation, task).await?;
        require(
            current.status == talos_types::swarm::TaskStatus::Active
                && current.revision == *revision,
        )?;
        let rows: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT seq,sender,body FROM swarm_board_posts WHERE task_id=?
             AND objective_revision=? AND plan_revision=? AND client_request_id='' ORDER BY seq",
        )
        .bind(task)
        .bind(number(revision.objective_revision)?)
        .bind(number(revision.plan_revision)?)
        .fetch_all(&mut *tx)
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(rows
            .into_iter()
            .map(|(seq, sender, body)| BoardPost {
                seq: seq as u64,
                sender,
                body,
            })
            .collect())
    }

    /// Return only tasks belonging to this source generation, newest first.
    pub async fn swarm_tasks(&self, owner: &SwarmOwner) -> TalosResult<Vec<TaskSnapshot>> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = check_owner(&mut tx, owner, true).await?;
        let tasks: Vec<String> = sqlx::query_scalar(
            "SELECT task_id FROM swarm_tasks WHERE source_id=? AND source_generation=?
             AND account_id=? AND computer_id=? ORDER BY rowid DESC",
        )
        .bind(&owner.session_id)
        .bind(generation)
        .bind(&owner.account_id)
        .bind(&owner.computer_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(database_error)?;
        let mut results = Vec::with_capacity(tasks.len());
        for task in tasks {
            results.push(snapshot(&mut tx, owner, generation, &task).await?);
        }
        tx.commit().await.map_err(database_error)?;
        Ok(results)
    }

    /// Service validates the plan. Save the exact review receipt before any
    /// assignment exists, even if a retry arrives after edits or confirmation.
    pub async fn start_swarm(
        &self,
        owner: &SwarmOwner,
        request_id: &str,
        objective: &str,
        plan: &SwarmPlan,
    ) -> TalosResult<TaskSnapshot> {
        validate_request_id(request_id)?;
        if objective.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Missing Swarm objective.",
            ));
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = check_owner(&mut tx, owner, false).await?;
        let digest = Sha256::digest(encode(&(objective, plan))?.as_bytes()).to_vec();
        let previous: Option<(Vec<u8>, String)> = sqlx::query_as(
            "SELECT request_hash,receipt FROM swarm_tasks t JOIN swarm_commands c USING(task_id)
             WHERE source_id=? AND source_generation=? AND account_id=? AND computer_id=?
               AND start_request_id=? AND caller='owner' AND operation='start' AND c.request_id=t.start_request_id",
        )
        .bind(&owner.session_id)
        .bind(generation)
        .bind(&owner.account_id)
        .bind(&owner.computer_id)
        .bind(request_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?;
        if let Some((original, receipt)) = previous {
            if original != digest {
                return Err(TalosError::new(
                    ErrorCode::IdempotencyConflict,
                    "This request ID identifies a different Swarm start.",
                ));
            }
            tx.commit().await.map_err(database_error)?;
            return decode(&receipt);
        }
        let task = Uuid::now_v7().to_string();
        sqlx::query("INSERT INTO swarm_tasks(task_id, account_id, computer_id, source_id, source_generation,
                     objective, objective_revision, plan_revision, status, plan_json, start_request_id)
                     VALUES(?,?,?,?,?,?,1,1,'pendingConfirmation',?,?)")
            .bind(&task).bind(&owner.account_id).bind(&owner.computer_id).bind(&owner.session_id)
            .bind(generation).bind(objective).bind(encode(plan)?).bind(request_id)
            .execute(&mut *tx).await.map_err(database_error)?;
        let result = snapshot(&mut tx, owner, generation, &task).await?;
        sqlx::query(
            "INSERT INTO swarm_commands(task_id,caller,operation,request_id,request_hash,receipt)
                     VALUES(?,'owner','start',?,?,?)",
        )
        .bind(&task)
        .bind(request_id)
        .bind(digest)
        .bind(encode(&result)?)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(result)
    }
}
