//! Client Session delivery reservation and authorized attribution on the selected Worker.

use crate::ingress::WorkerExecution;
use agent_protocol::{
    DeliveryAttribution, DeliveryCommand, DeliveryReply, DeliveryScope, NodeAuth,
};
use talos_agent_store::{
    WorkerDeliveryAttributionRequester, WorkerDeliveryAuthor, WorkerDeliveryInput,
    WorkerDeliveryReceipt, WorkerDeliveryReceiptStatus, WorkerDeliveryRequester,
    WorkerDeliveryReservationRequest,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    SessionDeliveryAuthor, SessionDeliveryStatus, SessionSendInput, SessionSendRequest,
    SessionSendResponse,
};

impl WorkerExecution {
    pub(crate) async fn session_delivery(
        &self,
        auth: &NodeAuth,
        scope: DeliveryScope,
        peer: &str,
        owner: &str,
        command: DeliveryCommand,
    ) -> TalosResult<DeliveryReply> {
        let session = scope.session();
        let account = self.authorize_queue(auth, session)?;
        if owner.trim().is_empty()
            || account.as_deref().is_some_and(|user| user != owner)
            || (self.management_agents.is_some()
                && !matches!(command, DeliveryCommand::InvalidatePolicy))
        {
            return Err(TalosError::authorization_denied());
        }
        let store = self.execution_store.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker Session delivery is unavailable.",
            )
        })?;
        let mut reply = DeliveryReply::default();
        match (&scope, command) {
            (DeliveryScope::Saved(session), DeliveryCommand::InvalidatePolicy) => {
                let _mutation = self.automation_mutations.write().await;
                let _priority = self.lock_queue_priority(&session.session_id).await;
                let _ownership = self.session_owner().pin(&session.session_id)?;
                self.authorize_queue(auth, session)?;
                let _reservation = self.reserve_binding_update(session, peer).await?;
                if let Some(saved) = store.session_scope(&session.session_id).await? {
                    if saved.agent_id != session.agent_id
                        || saved.workspace != session.workspace
                        || session
                            .definition
                            .as_ref()
                            .is_some_and(|definition| Some(definition) != saved.definition.as_ref())
                    {
                        return Err(TalosError::authorization_denied());
                    }
                    store
                        .invalidate_delivery_policy(&session.session_id)
                        .await?;
                }
            }
            (DeliveryScope::Saved(_), DeliveryCommand::Replay(request))
                if request.session_id == session.session_id =>
            {
                reply.receipt = store
                    .replay_delivery(&client_request(owner, request))
                    .await?
                    .map(receipt_to_send_response);
            }
            (DeliveryScope::Prepared(context), DeliveryCommand::Reserve(request))
                if request.session_id == session.session_id
                    && matches!(
                        context.tree_identity,
                        talos_types::SessionTreeIdentity::Primary
                    ) =>
            {
                let _policy = self.automation_mutations.read().await;
                let _ownership = self.session_owner().pin(&session.session_id)?;
                let request = client_request(owner, request);
                if store
                    .delivery_policy_invalidated(&session.session_id)
                    .await?
                {
                    // Replay is read-only. A retry cannot republish a superseded policy.
                    let receipt = store.replay_delivery(&request).await?.ok_or_else(|| {
                        TalosError::new(
                            ErrorCode::ServiceUnavailable,
                            "Session settings need to be refreshed before delivery.",
                        )
                    })?;
                    reply.receipt = Some(receipt_to_send_response(receipt));
                    return Ok(reply);
                }
                let binding = self.automation_binding(auth, (**context).clone(), peer)?;
                let mut policy = binding.context().clone();
                policy.history_cursor = context.history_cursor.clone();
                let receipt = store
                    .reserve_delivery_with_policy(&request, self.delivery_limits(), Some(&policy))
                    .await?;
                if matches!(receipt.status, WorkerDeliveryReceiptStatus::Pending) {
                    self.notify_session_idle(&receipt.target_session_id);
                }
                reply.receipt = Some(receipt_to_send_response(receipt));
            }
            (DeliveryScope::Saved(_), DeliveryCommand::Attribution { delivery_ids })
                if delivery_ids.len() <= agent_protocol::DELIVERY_ATTRIBUTION_PAGE =>
            {
                // Forked history may reference an original target on this Worker. The
                // Server rechecks that target's access and generation before disclosure.
                store
                    .primary_session_history_state(&session.session_id, owner)
                    .await?;
                for delivery_id in delivery_ids {
                    reply.attributions.extend(
                        store
                            .delivery_attribution(&delivery_id, owner)
                            .await?
                            .map(delivery_attribution),
                    );
                }
            }
            _ => return Err(TalosError::authorization_denied()),
        }
        Ok(reply)
    }
}

fn delivery_attribution(item: talos_agent_store::WorkerDeliveryAttribution) -> DeliveryAttribution {
    let trigger_source = match item.requester {
        WorkerDeliveryAttributionRequester::User { user_id } => {
            SessionDeliveryAuthor::User { user_id }
        }
        WorkerDeliveryAttributionRequester::Agent { agent_id } => {
            SessionDeliveryAuthor::Agent { agent_id }
        }
    };
    let author = match item.author {
        WorkerDeliveryAuthor::User { user_id } => SessionDeliveryAuthor::User { user_id },
        WorkerDeliveryAuthor::Agent { agent_id } => SessionDeliveryAuthor::Agent { agent_id },
    };
    DeliveryAttribution {
        delivery_id: item.delivery_id,
        target_session_id: item.target_session_id,
        target_generation: item.target_generation,
        admitted_turn_id: item.admitted_turn_id,
        trigger_source,
        message_id: item.message_id,
        author,
        forward_source_turn: item.forward_source_turn,
        forward_source_generation: item.forward_source_generation,
        author_source_turn: item.author_source_turn,
        author_source_generation: item.author_source_generation,
    }
}

fn client_request(user_id: &str, request: SessionSendRequest) -> WorkerDeliveryReservationRequest {
    let input = match request.input {
        SessionSendInput::Text { text } => WorkerDeliveryInput::Text { text },
        SessionSendInput::Forward { turn, message_id } => WorkerDeliveryInput::Forward {
            source_turn: turn,
            message_id,
        },
    };
    WorkerDeliveryReservationRequest {
        requester: WorkerDeliveryRequester::Client {
            user_id: user_id.to_owned(),
            client_request_id: request.client_request_id,
        },
        target_session_id: request.session_id,
        input,
        authorization_boundary: None,
    }
}

pub(crate) fn receipt_to_send_response(receipt: WorkerDeliveryReceipt) -> SessionSendResponse {
    let status = match receipt.status {
        WorkerDeliveryReceiptStatus::Pending => SessionDeliveryStatus::Pending,
        WorkerDeliveryReceiptStatus::Admitted { turn } => SessionDeliveryStatus::Admitted { turn },
        WorkerDeliveryReceiptStatus::Rejected { reason } => {
            SessionDeliveryStatus::Rejected { reason }
        }
    };
    SessionSendResponse {
        delivery_id: receipt.delivery_id,
        message_id: receipt.message_id,
        status,
    }
}
