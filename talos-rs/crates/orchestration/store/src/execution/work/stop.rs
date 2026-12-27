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

    pub async fn agent_delegations(&self, primary: &str) -> TalosResult<Vec<AgentDelegation>> {
        let rows: Vec<(String, String, String, bool)> = sqlx::query_as(&format!(
            "SELECT o.operation_id,d.request_id,o.recipient,o.state='pending' {PUBLIC_BRANCHES}
             AND o.state IN ('pending','admitted') ORDER BY o.source_offset,o.operation_id"
        ))
        .bind(primary)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(rows
            .into_iter()
            .map(|(id, request_id, agent_id, queued)| AgentDelegation {
                id,
                request_id,
                agent_id,
                queued,
            })
            .collect())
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
    let stopped: Vec<(String, Option<String>)> = sqlx::query_as(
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
        RETURNING target_session, admitted_turn",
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
    for (session, turn) in stopped {
        let Some(turn) = turn else { continue };
        let active:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sessions s
            WHERE s.session_key=? AND s.active_turn_id=?
              AND NOT EXISTS(SELECT 1 FROM agent_operations o WHERE o.target_session=s.session_key
                AND o.target_generation=s.generation AND o.admitted_turn=s.active_turn_id AND o.state='admitted'))")
            .bind(&session).bind(&turn).fetch_one(&mut **tx).await.map_err(database_error)?;
        let identity = AgentTurnRef::new(session, turn);
        if active && !live.contains(&identity) {
            live.push(identity);
        }
    }
    Ok(Some(live))
}
