//! Publish product-owned execution settings to the embedded Worker without callbacks.

use talos_error::{ErrorCode, TalosError};
use talos_store::session::SessionRecord;
use talos_types::{AgentTurnRef, SessionPatch};

use super::TalosService;
use crate::{EmbeddedSessionDeliveryGuard, EmbeddedSessionDeliveryPort, ServiceResult};

impl TalosService {
    pub(super) async fn acquire_delivery_policy_gate(
        &self,
        port: &dyn EmbeddedSessionDeliveryPort,
        session_id: &str,
    ) -> EmbeddedSessionDeliveryGuard {
        port.acquire_session_delivery_gate(session_id).await
    }

    pub(super) async fn delivery_policy_context(
        &self,
        session: &SessionRecord,
    ) -> ServiceResult<agent_protocol::AgentContext> {
        // No Turn is created here; only configuration fields are persisted by the Worker.
        self.sessions
            .build_prepared_agent_context(session, AgentTurnRef::new(&session.id, ""), None)
            .await
    }

    pub(super) async fn patch_execution_settings(
        &self,
        session: SessionRecord,
        patch: SessionPatch,
        guard_execution: bool,
    ) -> ServiceResult<SessionRecord> {
        let execution_change = patch.conf.is_some()
            || patch.current_directory.is_some()
            || patch.reset_permission_mode;
        let port = (session.execution_node_id == "embedded" && execution_change)
            .then(|| self.turns.embedded_session_delivery_port())
            .flatten();
        let _ownership = self.turns.pin_session(&session.id)?;
        let _gate = match port.as_ref() {
            Some(port) => Some(
                self.acquire_delivery_policy_gate(port.as_ref(), &session.id)
                    .await,
            ),
            None => None,
        };
        let _execution_guard = if guard_execution {
            Some(
                self.execution_gate
                    .for_node(&session.execution_node_id)
                    .write_owned()
                    .await,
            )
        } else {
            None
        };
        if guard_execution {
            self.turns.preflight_projected_turn(&session).await?;
        }
        let Some(port) = port else {
            return self.access.patch_session(session, patch).await;
        };
        let session = self
            .sessions
            .load_record(&session.id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::SessionNotFound,
                    "Session is no longer available.",
                )
            })?;
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        // Validate and resolve before invalidation so rejected patches leave queued sends usable.
        let (prepared, pinned) = self
            .sessions
            .prepare_session_settings(session, patch)
            .await?;
        // Commit invalidation first. A persistence error or crash leaves delivery blocked.
        port.invalidate_delivery_policy(&prepared.id).await?;
        let updated = self
            .sessions
            .persist_session_settings(prepared, pinned)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::SessionNotFound,
                    "Session is no longer available.",
                )
            })?;
        // Settings remain saved even when a missing checkout prevents autonomous execution.
        let refresh: ServiceResult<()> = async {
            let context = self.delivery_policy_context(&updated).await?;
            if context.history_cursor.is_some() {
                match port.publish_delivery_policy(&context).await {
                    Err(error) if error.is_code(ErrorCode::SessionNotFound) => {}
                    result => result?,
                }
            }
            Ok(())
        }
        .await;
        if let Err(error) = refresh {
            talos_logging::report_error(
                &error.context(
                    "Refresh Worker delivery configuration after Session settings changed.",
                ),
            );
        }
        Ok(updated)
    }
}
