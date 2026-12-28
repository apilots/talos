//! Finish committed product effects before removing their execution source or identity.
use super::TurnService;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::SessionBinding;

impl TurnService {
    /// The caller holds the product's admission guard and verifies execution idleness.
    /// Preparation applies existing receipts without dispatching follow-up work.
    pub(crate) async fn prepare_session_destruction(
        &self,
        session: &SessionBinding,
    ) -> TalosResult<talos_types::SessionHistoryCursor> {
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        let (context, source) = self.ensure_session_idle(session).await?;
        if let Some(store) = &self.core.execution_store {
            store
                .ensure_swarm_source_idle(&session.id, source.history_generation)
                .await?;
        }
        self.deliver_events(&context).await?;
        self.settle_product_before_destruction(&session.id).await?;
        Ok(source)
    }

    /// Every descendant must finish before retirement of the first binding.
    pub(crate) async fn settle_product_before_destruction(
        &self,
        session_id: &str,
    ) -> TalosResult<()> {
        loop {
            let before = self
                .delivery
                .event_service
                .pending_settlements(session_id)
                .await?;
            if before.is_empty() {
                return Ok(());
            }
            self.recover_pending_settlements(session_id).await?;
            let after = self
                .delivery
                .event_service
                .pending_settlements(session_id)
                .await?;
            if after
                .iter()
                .any(|remaining| before.iter().any(|prior| prior.cursor == remaining.cursor))
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Session product settlement must finish before clearing or deleting its history.",
                ));
            }
        }
    }
}
