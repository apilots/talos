//! Session deletion requires confirmed idle execution, with a bounded preflight.
use super::{Actor, ServiceResult, TalosService};
use talos_error::{ErrorCode, TalosError};

const UNCONFIRMED_DELETION_MESSAGE: &str =
    "Session deletion could not confirm idle execution. Retry when its Computer is available.";
const DELETION_PREFLIGHT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

impl TalosService {
    /// Bound Worker verification and cleanup for the entire Session tree.
    /// An unavailable Worker never proves idleness. Only a successful preflight
    /// permits the original Store deletion and transactional Sync capture.
    pub async fn delete_session(&self, actor: &Actor, session_id: &str) -> ServiceResult<bool> {
        let session = self.access.load_session_binding(actor, session_id).await?;
        let _ownership = self.turns.pin_session(session_id)?;
        self.sessions.ensure_execution_supported(session_id).await?;
        let removed = self
            .sessions
            .execution_node_permanently_removed(&session)
            .await?;
        let _admission = if removed {
            None
        } else {
            self.sessions
                .ensure_execution_product_binding(&session)
                .await?;
            self.nodes
                .acquire_managed_worker(actor, &session.execution_node_id)
                .await?
        };
        let (session, _guards) = tokio::time::timeout(DELETION_PREFLIGHT_TIMEOUT, async {
            let guard = self
                .execution_gate
                .for_node(&session.execution_node_id)
                .write_owned()
                .await;
            let mut depths = std::collections::HashMap::new();
            if !removed {
                self.connect_selected_computer(actor, &session.execution_node_id)
                    .await?;
                for (child, depth) in self
                    .sessions
                    .refresh_child_directory(&session, None)
                    .await?
                {
                    depths.insert(child.id, depth);
                }
            }
            let mut tree = self
                .sessions
                .list_subagent_tree_records(session_id.into(), None)
                .await?;
            // Worker pages supply depth. Previously bound children may already
            // have been retired, so keep them in the cleanup with depth zero.
            tree.sort_by_key(|record| {
                std::cmp::Reverse(depths.get(&record.id).copied().unwrap_or_default())
            });
            let mut leases = Vec::new();
            for child in &tree {
                leases.extend(self.turns.pin_session(&child.id)?);
            }
            tree.push(session.clone());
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
        self.sessions.delete_session(session).await
    }
    /// Keep local admission fenced while retiring an embedded registration.
    pub async fn guard_local_registration_retirement(
        &self,
        owner: &str,
    ) -> ServiceResult<tokio::sync::OwnedRwLockWriteGuard<()>> {
        let guard = self.execution_gate.for_node("embedded").write_owned().await;
        self.sessions.reject_active_local_turns(owner).await?;
        Ok(guard)
    }
}
