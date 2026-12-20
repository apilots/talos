use super::{AgentExecutionStore, CommandLease, CommandReservation, IdempotencyReservation};
use crate::session::DatabaseSessionStore;
use async_trait::async_trait;
use talos_error::TalosResult;

#[async_trait]
impl AgentExecutionStore for DatabaseSessionStore {
    async fn delivery_cursor(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<agent_protocol::AgentSessionEventCursor>> {
        super::super::delivery::cursor(self, session_id).await
    }
    async fn commit_delivery(
        &self,
        params: super::super::DeliveryParams,
    ) -> TalosResult<super::super::DeliveryCommit> {
        super::super::delivery::commit(self, params).await
    }
    async fn pending_worker_settlements(
        &self,
        session_id: &str,
    ) -> TalosResult<Vec<super::super::SettlementReceipt>> {
        super::super::delivery::pending(self, session_id).await
    }

    async fn complete_worker_settlement(
        &self,
        cursor: &agent_protocol::AgentSessionEventCursor,
    ) -> TalosResult<()> {
        self.storage.execute("DELETE FROM settlement_receipts WHERE session_id=? AND history_generation=? AND worker_offset=?", &[&cursor.session_id, &cursor.generation.to_string(), &cursor.offset.to_string()]).await?;
        Ok(())
    }

    async fn history_generation(&self, session_id: &str) -> TalosResult<Option<u64>> {
        let rows = self
            .storage
            .query(
                "SELECT history_generation FROM sessions WHERE session_key = ?",
                &[session_id],
            )
            .await?;
        rows.first()
            .map(|row| {
                row.get_i64("history_generation")
                    .and_then(|generation| u64::try_from(generation).ok())
                    .ok_or_else(|| {
                        talos_error::TalosError::internal(
                            "Session history generation is unavailable.",
                        )
                    })
            })
            .transpose()
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn test_journal(&self) -> &crate::test_support::Journal {
        self.journal
            .get_or_init(crate::test_support::Journal::new)
            .await
    }

    async fn reserve_command(
        &self,
        reservation: CommandReservation,
    ) -> TalosResult<IdempotencyReservation> {
        super::idempotency::reserve(self, reservation).await
    }

    async fn release_command(
        &self,
        lease: CommandLease,
        disposition: super::CommandRelease,
    ) -> TalosResult<()> {
        super::idempotency::release(self, lease, disposition).await
    }
}
