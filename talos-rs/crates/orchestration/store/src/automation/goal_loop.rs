//! The product directory retains only provenance, migration and wake routing.
use crate::sqlite_helpers::{
    decode_json, encode_json, StorageQueryExt, StorageRowExt, StorageTxQueryExt,
};
use agent_protocol::{AutomationImport, ImportedLoop, ImportedOrigin};
use std::sync::Arc;
use talos_agent_api::AgentTurnRef;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::{Row, Storage, StorageTransaction};
use talos_types::{AutomationTurnOrigin, SessionGoal, SessionLoop};
mod admission;
mod records;
pub(crate) use admission::bind_replayed_admission_origin;
use records::{goal_from_row, loop_from_row};
#[cfg(any(test, feature = "test-support"))]
mod legacy_fixture;

#[derive(Clone)]
pub struct DatabaseAutomationStore {
    storage: Arc<dyn Storage>,
}
impl DatabaseAutomationStore {
    pub fn new(storage: Arc<dyn Storage>) -> Self {
        Self { storage }
    }

    pub async fn list_binding(
        &self,
        owner: &str,
        node: &str,
        excluded: Option<&str>,
    ) -> TalosResult<Option<String>> {
        let rows = self.storage.query(
            "SELECT session_key FROM sessions WHERE user_id=? AND execution_node_id=?
            AND execution_architecture='worker' AND NULLIF(parent_session_id,'') IS NULL AND session_key<>? ORDER BY last_activity DESC,session_key LIMIT 1",
            &[owner, node,excluded.unwrap_or_default()],
        ).await?;
        Ok(rows.first().and_then(|row| row.get_string("session_key")))
    }

    pub async fn validate_bindings(
        &self,
        owner: &str,
        node: &str,
        ids: &[String],
    ) -> TalosResult<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let raw = encode_json(&ids, "automation bindings")?;
        if self.storage.exists("SELECT 1 FROM json_each(?) j WHERE NOT EXISTS(SELECT 1 FROM sessions s WHERE s.session_key=j.value AND s.user_id=? AND s.execution_node_id=? AND s.execution_architecture='worker' AND NULLIF(s.parent_session_id,'') IS NULL)", &[&raw,owner,node]).await? {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    pub async fn pending_imports(&self, owner: &str, node: &str) -> TalosResult<Vec<String>> {
        let rows=self.storage.query("SELECT s.session_key FROM sessions s LEFT JOIN worker_automation_routes r ON s.session_key=r.session_id
            WHERE s.user_id=? AND s.execution_node_id=? AND COALESCE(r.imported,0)=0 AND s.execution_architecture='worker' AND NULLIF(s.parent_session_id,'') IS NULL
            AND (EXISTS(SELECT 1 FROM session_goals g WHERE g.session_id=s.session_key)
              OR EXISTS(SELECT 1 FROM session_loops l WHERE l.session_id=s.session_key)) ORDER BY s.session_key",&[owner,node]).await?;
        Ok(rows
            .into_iter()
            .filter_map(|row| row.get_string("session_key"))
            .collect())
    }

    pub async fn legacy_session(
        &self,
        owner: &str,
        session_id: &str,
    ) -> TalosResult<Option<AutomationImport>> {
        let mut tx = self.storage.begin_read_transaction().await?;
        if !tx.exists("SELECT 1 FROM sessions s LEFT JOIN worker_automation_routes r ON s.session_key=r.session_id
            WHERE s.session_key=? AND s.user_id=? AND COALESCE(r.imported,0)=0 AND s.execution_architecture='worker' AND NULLIF(s.parent_session_id,'') IS NULL
            AND (EXISTS(SELECT 1 FROM session_goals g WHERE g.session_id=s.session_key)
              OR EXISTS(SELECT 1 FROM session_loops l WHERE l.session_id=s.session_key))", &[session_id,owner]).await? {
            return Ok(None);
        }
        let goals = tx
            .query(
                "SELECT * FROM session_goals WHERE session_id=? ORDER BY created_at,id",
                &[session_id],
            )
            .await?
            .iter()
            .map(goal_from_row)
            .collect::<TalosResult<Vec<_>>>()?;
        let loops = tx
            .query(
                "SELECT * FROM session_loops WHERE session_id=? ORDER BY created_at,id",
                &[session_id],
            )
            .await?
            .iter()
            .map(|row| {
                Ok(ImportedLoop {
                    definition: loop_from_row(row)?,
                    activation_turn_id: row.get_string("activation_turn_id"),
                    activation_call_id: row.get_string("activation_call_id"),
                    pending_turn_id: row.get_string("pending_turn_id"),
                    cleared: row.get_i64("cleared_at").is_some(),
                })
            })
            .collect::<TalosResult<Vec<_>>>()?;
        // Never transfer the event stream. Only unresolved settlement metadata
        // is needed by active definitions, since settled history stays readable.
        let rows=tx.query("SELECT turn_id,automation_origin_json,automation_input_message_id,automation_accounted_tokens,automation_loop_decision_json
            FROM visible_agent_events e WHERE e.session_id=? AND e.sequence=1 AND e.automation_origin_json IS NOT NULL
            AND (EXISTS(SELECT 1 FROM session_loops l WHERE l.session_id=e.session_id AND l.pending_turn_id=e.turn_id)
                OR EXISTS(SELECT 1 FROM session_goals g WHERE g.session_id=e.session_id AND g.latest_turn_id=e.turn_id)
                OR EXISTS(SELECT 1 FROM agent_active_turns a WHERE a.session_id=e.session_id AND a.turn_id=e.turn_id))",&[session_id]).await?;
        let turns = rows
            .iter()
            .map(|row| {
                Ok(ImportedOrigin {
                    turn_id: row.req_str("turn_id", "Invalid automation Turn.")?,
                    input: talos_types::AutomationInputOrigin {
                        message_id: row
                            .req_str("automation_input_message_id", "Invalid automation Input.")?,
                        origin: decode_json(
                            &row.get_string("automation_origin_json")
                                .ok_or_else(missing)?,
                            "automation origin",
                        )?,
                    },
                    accounted_tokens: row
                        .req_u64("automation_accounted_tokens", "Invalid automation usage.")?,
                    loop_decision: row
                        .get_string("automation_loop_decision_json")
                        .as_deref()
                        .map(|value| decode_json(value, "Loop wake decision"))
                        .transpose()?,
                })
            })
            .collect::<TalosResult<_>>()?;
        tx.rollback().await?;
        Ok(Some(AutomationImport {
            goals,
            loops,
            turns,
        }))
    }

    pub async fn acknowledge_import(&self, owner: &str, session_id: &str) -> TalosResult<()> {
        let changed = self
            .storage
            .execute(
                "INSERT INTO worker_automation_routes(session_id,imported)
            SELECT session_key,1 FROM sessions WHERE session_key=? AND user_id=?
                AND execution_architecture='worker' AND NULLIF(parent_session_id,'') IS NULL
            ON CONFLICT(session_id) DO UPDATE SET imported=1",
                &[session_id, owner],
            )
            .await?;
        if changed != 1 {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    pub async fn replace_wake_hint(
        &self,
        node: &str,
        hint: Option<(&str, i64)>,
    ) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        tx.execute("UPDATE worker_automation_routes SET due_at=NULL WHERE due_at IS NOT NULL AND session_id IN (SELECT session_key FROM sessions WHERE execution_node_id=?)",&[node]).await?;
        if let Some((session_id, due)) = hint {
            let changed = tx
                .execute(
                    "INSERT INTO worker_automation_routes(session_id,due_at)
                SELECT session_key,? FROM sessions WHERE session_key=? AND execution_node_id=?
                    AND execution_architecture='worker' AND NULLIF(parent_session_id,'') IS NULL
                ON CONFLICT(session_id) DO UPDATE SET due_at=excluded.due_at",
                    &[&due.to_string(), session_id, node],
                )
                .await?;
            if changed != 1 {
                tx.rollback().await?;
                return Err(TalosError::authorization_denied());
            }
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn due_sessions(&self, now: i64) -> TalosResult<Vec<(String, bool)>> {
        // An online Worker can accept all pending imports. Only an actual due
        // definition may wake a sleeping one. A Loop with no deadline cannot.
        let rows = self.storage.query(
            "WITH candidates(session_id, legacy, due_at) AS (
                SELECT session_id, 0, due_at FROM worker_automation_routes WHERE due_at<=?
                UNION ALL
                SELECT session_id, 1, CASE WHEN latest_turn_id IS NULL
                    THEN created_at + CAST(? AS INTEGER) ELSE CAST(? AS INTEGER) END
                FROM session_goals WHERE status='active'
                UNION ALL
                SELECT session_id, 1, next_due_at FROM session_loops
                WHERE status='active' AND cleared_at IS NULL
             )
             SELECT c.session_id, MAX(c.legacy) AS legacy FROM candidates c
             JOIN sessions s ON s.session_key=c.session_id
             LEFT JOIN managed_workers m ON m.node_id=s.execution_node_id
             WHERE s.execution_architecture='worker' AND NULLIF(s.parent_session_id,'') IS NULL
               AND (m.node_id IS NULL OR m.owner_user_id=s.user_id)
               AND (c.legacy=0 OR NOT EXISTS(
                    SELECT 1 FROM worker_automation_routes r WHERE r.session_id=c.session_id AND r.imported=1))
               AND ((m.desired='idle_sleep' AND c.due_at<=CAST(? AS INTEGER))
                    OR (c.legacy=1 AND (m.node_id IS NULL OR m.desired='running')))
             GROUP BY c.session_id ORDER BY c.session_id",
            &[&now.to_string(), &talos_types::AUTOMATION_INITIAL_DELAY_SECONDS.to_string(), &now.to_string(), &now.to_string()],
        ).await?;
        rows.into_iter()
            .map(|row| {
                Ok((
                    row.req_str("session_id", "Invalid automation Session")?,
                    row.get_i64("legacy") == Some(1),
                ))
            })
            .collect()
    }
    pub async fn input_origins(
        &self,
        turns: &[AgentTurnRef],
    ) -> TalosResult<Vec<(AgentTurnRef, talos_types::AutomationInputOrigin)>> {
        if turns.len() > 1000 {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Automation origin queries cannot exceed 1,000 Turns.",
            ));
        }
        let requested = encode_json(&turns, "automation data")?;
        let rows=self.storage.query("SELECT session_id,turn_id,automation_input_message_id,automation_origin_json FROM visible_agent_events WHERE sequence=1 AND automation_origin_json IS NOT NULL AND (session_id,turn_id) IN (SELECT json_extract(value,'$.sessionId'),json_extract(value,'$.turnId') FROM json_each(?))", &[&requested]).await?;
        rows.iter()
            .map(|row| {
                Ok((
                    AgentTurnRef::new(
                        row.get_string("session_id").ok_or_else(missing)?,
                        row.get_string("turn_id").ok_or_else(missing)?,
                    ),
                    talos_types::AutomationInputOrigin {
                        message_id: row
                            .get_string("automation_input_message_id")
                            .ok_or_else(missing)?,
                        origin: decode_json(
                            &row.get_string("automation_origin_json")
                                .ok_or_else(missing)?,
                            "automation data",
                        )?,
                    },
                ))
            })
            .collect()
    }
}
fn missing() -> TalosError {
    TalosError::new(
        ErrorCode::ResourceNotFound,
        "Automation object or Turn was not found.",
    )
}
fn conflict() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Session automation changed or conflicts with its current mode.",
    )
}

#[cfg(test)]
#[path = "goal_loop_tests.rs"]
mod tests;
