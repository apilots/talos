//! Revoke assignments, drain active Turns and retain private Session history.
use super::*;

pub(super) async fn running(tx: &mut Tx<'_>, task: &str) -> TalosResult<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM swarm_private_sessions r JOIN sessions s ON s.session_key=r.session_id
         WHERE r.task_id=? AND s.active_turn_id IS NOT NULL)",
    )
    .bind(task)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)
}

pub(super) async fn revoke(tx: &mut Tx<'_>, task: &str) -> TalosResult<()> {
    sqlx::query("UPDATE swarm_assignments SET revoked=1 WHERE task_id=? AND revoked=0")
        .bind(task)
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
    SqliteExecutionStore::drain_revoked(tx, task).await
}

impl SqliteExecutionStore {
    pub(super) async fn drain_revoked(tx: &mut Tx<'_>, task: &str) -> TalosResult<()> {
        // Preserve private history while preventing another admission. Use
        // the normal checkpoint cancellation bit for active executions.
        sqlx::query(
            "UPDATE turn_checkpoints SET cancellation_requested=1
            WHERE (session_id,generation,turn_id) IN (
                SELECT s.session_key,s.generation,s.active_turn_id FROM swarm_private_sessions p
                JOIN swarm_assignments a USING(task_id,assignment_id)
                JOIN sessions s ON s.session_key=p.session_id
                WHERE p.task_id=? AND a.revoked=1 AND s.active_turn_id IS NOT NULL)",
        )
        .bind(task)
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
        sqlx::query(
            "UPDATE sessions SET read_only=1 WHERE active_turn_id IS NULL AND session_key IN
            (SELECT p.session_id FROM swarm_private_sessions p JOIN swarm_assignments a USING(task_id,assignment_id)
              WHERE p.task_id=? AND a.revoked=1)",
        )
        .bind(task)
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
        Ok(())
    }

    pub(in crate::execution) async fn check_swarm_admission(
        tx: &mut Tx<'_>,
        id: &str,
    ) -> TalosResult<()> {
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM swarm_private_sessions p WHERE p.session_id=? AND NOT EXISTS(
             SELECT 1 FROM swarm_assignments a JOIN swarm_tasks t USING(task_id)
             JOIN sessions source ON source.session_key=t.source_id AND source.generation=t.source_generation
             JOIN sessions member ON member.session_key=a.session_id AND member.generation=a.generation
             WHERE member.user_id=t.account_id AND member.workspace_id=source.workspace_id
             AND member.retired=0 AND member.read_only=0 AND source.user_id=t.account_id AND source.read_only=0
             AND a.task_id=p.task_id AND a.assignment_id=p.assignment_id AND a.revoked=0 AND t.status='active'
             AND a.objective_revision=t.objective_revision AND a.plan_revision=t.plan_revision AND source.retired=0))",
        )
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .map_err(database_error)?;
        require(!blocked)
    }

    pub(in crate::execution) async fn settle_swarm_member(
        tx: &mut Tx<'_>,
        id: &str,
    ) -> TalosResult<()> {
        let task: Option<String> = sqlx::query_scalar(
            "SELECT p.task_id FROM swarm_private_sessions p JOIN swarm_assignments a USING(task_id,assignment_id)
             WHERE p.session_id=? AND a.revoked=1 LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?;
        if let Some(task) = task {
            sqlx::query("UPDATE sessions SET read_only=1 WHERE session_key=?")
                .bind(id)
                .execute(&mut **tx)
                .await
                .map_err(database_error)?;
            if !running(tx, &task).await? {
                sqlx::query(
            "UPDATE swarm_tasks SET status='cancelled' WHERE task_id=? AND status='cancelling'",
                )
                .bind(task)
                .execute(&mut **tx)
                .await
                .map_err(database_error)?;
            }
        }
        Ok(())
    }

    /// Check before provider maintenance and again under the Store writer lock.
    pub async fn ensure_swarm_source_idle(&self, id: &str, generation: u64) -> TalosResult<()> {
        let mut connection = self.pool.acquire().await.map_err(database_error)?;
        Self::check_source_members(&mut connection, id, generation).await
    }

    async fn check_source_members(
        connection: &mut sqlx::SqliteConnection,
        id: &str,
        generation: u64,
    ) -> TalosResult<()> {
        // A terminal task can still have private descendants draining.
        let busy: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM swarm_tasks t JOIN swarm_private_sessions p USING(task_id)
             JOIN sessions s ON s.session_key=p.session_id WHERE t.source_id=? AND t.source_generation=?
             AND s.active_turn_id IS NOT NULL)",
        )
        .bind(id)
        .bind(number(generation)?)
        .fetch_one(connection)
        .await
        .map_err(database_error)?;
        if busy {
            return Err(TalosError::new(
                ErrorCode::ActiveTurnRunning,
                "Cancel the running Swarm or wait for its members to finish first.",
            ));
        }
        Ok(())
    }

    pub(in crate::execution) async fn close_source_swarms(
        tx: &mut Tx<'_>,
        id: &str,
        generation: u64,
    ) -> TalosResult<()> {
        Self::check_source_members(tx, id, generation).await?;
        let tasks: Vec<String> = sqlx::query_scalar(
            "SELECT task_id FROM swarm_tasks WHERE source_id=? AND source_generation=? AND status NOT IN ('cancelled','completed','failed')",
        )
        .bind(id)
        .bind(number(generation)?)
        .fetch_all(&mut **tx)
        .await
        .map_err(database_error)?;
        for task in tasks {
            cancel(tx, &task).await?;
        }
        Ok(())
    }
}

pub(super) async fn cancel(tx: &mut Tx<'_>, task: &str) -> TalosResult<()> {
    revoke(tx, task).await?;
    let status = if running(tx, task).await? {
        "cancelling"
    } else {
        "cancelled"
    };
    sqlx::query("UPDATE swarm_tasks SET status=? WHERE task_id=?")
        .bind(status)
        .bind(task)
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
    Ok(())
}
