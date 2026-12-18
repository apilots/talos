//! Session deletion requires confirmed idle execution, with a bounded preflight.
use super::{Actor, ServiceResult, TalosService};
use talos_error::{ErrorCode, TalosError};

const UNCONFIRMED_DELETION_MESSAGE: &str =
    "Session deletion could not confirm idle execution. Retry when its Computer is available.";
const DELETION_PREFLIGHT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

impl TalosService {
    /// Reject known activity locally, then bound Worker verification and cleanup.
    /// An unavailable Worker never proves idleness. Only a successful preflight
    /// permits the original Store deletion and transactional Sync capture.
    pub async fn delete_session(&self, actor: &Actor, session_id: &str) -> ServiceResult<bool> {
        let session = self.access.load_session(actor, session_id).await?;
        let ownership = self.turns.pin_session(session_id)?;
        if ownership.is_none() {
            self.ensure_deletion_idle(session_id).await?;
        }
        let (session, _guards) = tokio::time::timeout(DELETION_PREFLIGHT_TIMEOUT, async {
            let guard = self
                .execution_gate
                .for_node(&session.execution_node_id)
                .write_owned()
                .await;
            self.sessions.ensure_execution_supported(session_id).await?;
            let removed = self
                .sessions
                .execution_node_permanently_removed(&session)
                .await?;
            if !removed {
                self.connect_selected_computer(actor, &session.execution_node_id)
                    .await?;
                self.sessions
                    .refresh_child_directory(&session, None)
                    .await?;
            }
            let mut tree = self
                .sessions
                .list_subagent_tree_records(session_id.into(), None)
                .await?;
            tree.sort_by_key(|record| {
                std::cmp::Reverse(match &record.tree_identity {
                    talos_store::session::SessionTreeIdentity::Primary => 0,
                    talos_store::session::SessionTreeIdentity::Subagent { path, .. } => {
                        path.depth()
                    }
                })
            });
            let mut leases = Vec::new();
            for child in &tree {
                leases.extend(self.turns.pin_session(&child.id)?);
            }
            tree.push(session.clone());
            if !removed && ownership.is_some() {
                for record in &tree {
                    self.turns.preflight_projected_turn(record).await?;
                }
            }
            self.ensure_deletion_idle(session_id).await?;
            if removed {
                // Permanent CP revocation fences all future access to this deleted node.
                // Only its idle product projection is removed; ordinary offline nodes still
                // require the Worker retirement preflight below.
                for record in &tree {
                    self.turns
                        .settle_product_before_destruction(&record.id)
                        .await?;
                }
                return Ok((session, (guard, leases)));
            }
            // Settle the entire tree before retiring any source. Retire exactly
            // the history we settled, even if another peer has since run a Turn.
            let mut prepared = Vec::with_capacity(tree.len());
            for record in &tree {
                let cursor = self.turns.prepare_session_destruction(record).await?;
                prepared.push((record, cursor));
            }
            for (record, cursor) in prepared {
                self.access.retire_session(record, cursor).await?;
            }
            Ok::<_, TalosError>((session, (guard, leases)))
        })
        .await
        .map_err(|_| TalosError::new(ErrorCode::ServiceUnavailable, UNCONFIRMED_DELETION_MESSAGE))?
        .map_err(|error| match error.error_code() {
            ErrorCode::ServiceUnavailable | ErrorCode::Timeout => TalosError::from_source(
                ErrorCode::ServiceUnavailable,
                UNCONFIRMED_DELETION_MESSAGE,
                error,
            ),
            _ => error,
        })?;
        // Do not time out the durable commit: a timed-out preflight cannot delete data.
        let deleted = self.sessions.delete_session(session).await?;
        if deleted {
            if let Some(automation) = self.turns.installed_automation() {
                automation.forget_session_dispatch(session_id);
            }
        }
        Ok(deleted)
    }

    async fn ensure_deletion_idle(&self, session_id: &str) -> ServiceResult<()> {
        if self.events.has_live_turn(session_id).await? {
            return Err(TalosError::new(
                ErrorCode::ActiveTurnRunning,
                "Session has a nonterminal Turn and cannot be deleted.",
            ));
        }
        if self.sessions.has_active_subagent_turn(session_id).await? {
            return Err(TalosError::new(
                talos_error::ErrorCode::ActiveTurnRunning,
                format!("session tree '{session_id}' has an active subagent turn"),
            ));
        }
        Ok(())
    }
}
