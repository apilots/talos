//! Session deletion requires confirmed idle execution, with a bounded preflight.
use crate::{Actor, ServiceResult, TalosService};
use talos_error::{ErrorCode, TalosError};

const UNCONFIRMED_DELETION_MESSAGE: &str =
    "Session deletion could not confirm idle execution. Retry when its Computer is available.";
const DELETION_PREFLIGHT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

impl TalosService {
    /// Execution verification and cleanup for the entire Session tree.
    /// An unavailable environment never proves idleness. Only a successful preflight
    /// permits the original Store deletion and transactional Sync capture.
    pub async fn delete_session(&self, actor: &Actor, session_id: &str) -> ServiceResult<bool> {
        let session = self.access.load_session_binding(actor, session_id).await?;
        if session.session_kind == talos_types::SessionKind::Primary
            && !matches!(
                self.sessions.find_agent_conversation(session_id).await?,
                Some((_, true))
            )
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "A fixed Agent conversation cannot be deleted independently.",
            ));
        }
        let ownership = self.turns.pin_session(session_id)?;
        self.sessions.ensure_execution_supported(session_id).await?;
        let gate = self.turns.session_gate().clone();
        let op_token = gate.next_operation_token();
        let mut reservations = vec![gate.reserve_maintenance_with_token(
            session_id,
            op_token,
            Some(crate::turns::SessionMaintenance::Retire),
        )?];
        let (session, _guards) =
            crate::turns::session_gate::with_maintenance_token(op_token, async {
                tokio::time::timeout(DELETION_PREFLIGHT_TIMEOUT, async {
                    let computer = self
                        .execution_gate
                        .for_key(talos_types::LOCAL_COMPUTER_ID)
                        .write_owned()
                        .await;
                    let mut depths = std::collections::HashMap::new();
                    self.connect_selected_computer(actor, talos_types::LOCAL_COMPUTER_ID)
                        .await?;
                    for (child, depth) in self
                        .sessions
                        .refresh_child_directory(&session, None)
                        .await?
                    {
                        depths.insert(child.id, depth);
                    }
                    let mut tree = self
                        .sessions
                        .list_subagent_tree_bindings(session_id.into(), None)
                        .await?;
                    // Execution tree pages supply depth. Previously bound children may already
                    // have been retired, so keep them in the cleanup with depth zero.
                    tree.sort_by_key(|record| {
                        std::cmp::Reverse(depths.get(&record.id).copied().unwrap_or_default())
                    });
                    let mut leases = Vec::new();
                    for child in &tree {
                        leases.extend(self.turns.pin_session(&child.id)?);
                        reservations.push(gate.reserve_maintenance_with_token(
                            &child.id,
                            op_token,
                            Some(crate::turns::SessionMaintenance::Retire),
                        )?);
                    }
                    tree.push(session.clone());
                    // Settle the entire tree before retiring any source. Retire exactly
                    // the history we settled, even if another peer has since run a Turn.
                    let mut prepared = Vec::with_capacity(tree.len());
                    for record in tree {
                        let cursor = self.turns.prepare_session_destruction(&record).await?;
                        prepared.push((record, cursor));
                    }
                    // Only the Session tree outlives a timeout. The caller owns Computer
                    // admission through product deletion, or until the preflight is dropped.
                    let mut guards = (ownership, reservations, leases);
                    for (record, cursor) in prepared {
                        let turns = self.turns.clone();
                        let automation = self.session_automation.clone();
                        guards = self
                            .turns
                            .finish_maintenance(op_token, async move {
                                turns.retire_session(&record, cursor).await?;
                                if let Some(automation) = automation {
                                    automation.forget_session_dispatch(&record.id);
                                }
                                Ok(guards)
                            })
                            .await?;
                    }
                    Ok::<_, TalosError>((session, (computer, guards)))
                })
                .await
                .map_err(|_| {
                    TalosError::new(ErrorCode::ServiceUnavailable, UNCONFIRMED_DELETION_MESSAGE)
                })?
                .map_err(|error| match error.error_code() {
                    ErrorCode::ServiceUnavailable | ErrorCode::Timeout => TalosError::from_source(
                        ErrorCode::ServiceUnavailable,
                        UNCONFIRMED_DELETION_MESSAGE,
                        error,
                    ),
                    _ => error,
                })
            })
            .await?;
        // Do not time out the durable commit: a timed-out preflight cannot delete data.
        self.sessions.delete_session(session).await
    }
}
