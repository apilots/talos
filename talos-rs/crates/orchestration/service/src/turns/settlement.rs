use super::TurnService;
use talos_error::TalosResult;
impl TurnService {
    pub(super) async fn complete_settlement(
        &self,
        cursor: &agent_protocol::AgentSessionEventCursor,
    ) -> TalosResult<()> {
        let scope = self.timeline_scope(&cursor.session_id).await?;
        self.core
            .execution_store()?
            .update_delivery(
                &scope,
                cursor.generation,
                talos_store::timeline::DeliveryWrite::Settle {
                    offset: cursor.offset,
                },
            )
            .await?;
        Ok(())
    }

    /// Publish only the notice newly committed with this settlement receipt.
    pub(super) async fn complete_settlement_with_notice(
        &self,
        cursor: &agent_protocol::AgentSessionEventCursor,
        notice: talos_agent_api::TimelineSystemNotice,
    ) -> TalosResult<bool> {
        if notice.identity.session_id != cursor.session_id
            || self
                .delivery
                .event_service
                .history_generation(&cursor.session_id)
                .await?
                != Some(cursor.generation)
        {
            return Err(super::notice::expired_notice_error());
        }
        let (event, inserted) = self
            .persist_notice(notice, Some(format!("settled:{}", cursor.offset)), false)
            .await?;
        self.complete_settlement(cursor).await?;
        if inserted {
            self.delivery.event_service.broadcast_committed(event);
        }
        Ok(inserted)
    }

    /// Append one keyed typed Primary terminal outcome notice, acknowledge settlement,
    /// then broadcast the committed notice and refreshed active-turn state.
    #[allow(dead_code)]
    pub(crate) async fn publish_primary_outcome(
        &self,
        cursor: &agent_protocol::AgentSessionEventCursor,
        identity: talos_agent_api::AgentTurnRef,
        occurred_at: i64,
        outcome: talos_agent_api::PrimaryTurnOutcomeNotice,
    ) -> TalosResult<bool> {
        let notice =
            talos_agent_api::TimelineSystemNotice::primary_outcome(identity, occurred_at, outcome);
        let inserted = self.complete_settlement_with_notice(cursor, notice).await?;
        if inserted {
            let _ = self
                .delivery
                .event_service
                .publish_active_turn(&cursor.session_id)
                .await;
        }
        Ok(inserted)
    }
}
