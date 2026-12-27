//! The journal owns progress. Only effects awaiting presentation cross this boundary.
use super::TimelineEventService;
use agent_protocol::AgentSessionEventCursor;
use talos_error::TalosResult;
use talos_store::timeline::DeliveryRead;

pub(crate) use talos_store::timeline::{PendingEffect, PendingEffectKind};

impl TimelineEventService {
    pub(crate) async fn delivery_cursor(
        &self,
        id: &str,
    ) -> TalosResult<Option<AgentSessionEventCursor>> {
        let (store, scope, generation) = self.timeline_scope(id).await?;
        let reply = crate::service::while_running(
            &self.stopped,
            store.read_delivery(&scope, generation, DeliveryRead::Cursor),
        )
        .await?;
        Ok(
            (reply.delivered_offset > 0).then(|| AgentSessionEventCursor {
                session_id: id.into(),
                generation,
                offset: reply.delivered_offset,
            }),
        )
    }

    pub(crate) async fn pending_settlements(&self, id: &str) -> TalosResult<Vec<PendingEffect>> {
        let (store, scope, generation) = self.timeline_scope(id).await?;
        let reply = crate::service::while_running(
            &self.stopped,
            store.read_delivery(&scope, generation, DeliveryRead::Pending),
        )
        .await?;
        Ok(reply.pending)
    }
}
