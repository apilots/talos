//! Embedded client Session delivery reservation and authorized attribution lookup on `TalosWorker`.

use talos_agent_store::{
    WorkerDeliveryAttributionRequester, WorkerDeliveryAuthor, WorkerDeliveryInput,
    WorkerDeliveryReceipt, WorkerDeliveryReceiptStatus, WorkerDeliveryRequester,
    WorkerDeliveryReservationRequest,
};
use talos_error::TalosResult;
use talos_types::{
    AgentRef, EmbeddedDeliveryAttribution, SessionDeliveryAuthor, SessionDeliveryStatus,
    SessionDeliveryTriggerSource, SessionSendInput, SessionSendRequest, SessionSendResponse,
};

use crate::TalosWorker;

impl TalosWorker {
    /// Invalidate trusted execution settings before the product owner mutates them.
    pub async fn invalidate_delivery_policy(&self, session_id: &str) -> TalosResult<()> {
        self.execution_store
            .invalidate_delivery_policy(session_id)
            .await
    }

    /// Publish current settings while the product owner holds Session ownership and delivery gate.
    pub async fn publish_delivery_policy(
        &self,
        context: &agent_protocol::AgentContext,
    ) -> TalosResult<()> {
        let context = self.resolve_delivery_policy_binding(context)?;
        self.execution_store.publish_delivery_policy(&context).await
    }

    /// Return an existing authorized receipt before building or changing execution settings.
    pub async fn replay_client_delivery(
        &self,
        user_id: &str,
        request: SessionSendRequest,
    ) -> TalosResult<Option<SessionSendResponse>> {
        self.execution_store
            .replay_delivery(&client_request(user_id, request))
            .await
            .map(|receipt| receipt.map(receipt_to_send_response))
    }

    /// Atomically publish execution settings with a newly accepted client request.
    pub async fn reserve_client_delivery(
        &self,
        user_id: &str,
        request: SessionSendRequest,
        context: &agent_protocol::AgentContext,
    ) -> TalosResult<SessionSendResponse> {
        let worker_request = client_request(user_id, request);
        let context = self.resolve_delivery_policy_binding(context)?;
        let limits = self
            .delivery_admission
            .config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .agent
            .session_delivery;
        let receipt = self
            .execution_store
            .reserve_delivery_with_policy(&worker_request, limits, Some(&context))
            .await?;
        if matches!(receipt.status, WorkerDeliveryReceiptStatus::Pending) {
            self.delivery_drain
                .notify_session_ready(&receipt.target_session_id);
        }
        Ok(receipt_to_send_response(receipt))
    }

    fn resolve_delivery_policy_binding(
        &self,
        context: &agent_protocol::AgentContext,
    ) -> TalosResult<agent_protocol::AgentContext> {
        let mut context = context.clone();
        context.session.workspace = self
            .delivery_admission
            .config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .resolve_workspace(
                &context.session.workspace.workspace_id,
                &context.session.workspace.user_id,
            )?;
        Ok(context)
    }

    /// Read authorized Worker-local delivery attribution metadata for `session/history`.
    pub async fn read_delivery_attribution(
        &self,
        delivery_id: &str,
        user_id: &str,
    ) -> TalosResult<Option<EmbeddedDeliveryAttribution>> {
        let attribution = self
            .execution_store
            .delivery_attribution(delivery_id, user_id)
            .await?;
        Ok(attribution.map(|item| {
            let trigger_source = match item.requester {
                WorkerDeliveryAttributionRequester::User { user_id } => {
                    SessionDeliveryTriggerSource::User { user_id }
                }
                WorkerDeliveryAttributionRequester::Agent { agent_id } => {
                    SessionDeliveryTriggerSource::Agent {
                        agent: AgentRef {
                            node_id: "embedded".to_owned(),
                            agent_id,
                        },
                    }
                }
            };
            let author = match item.author {
                WorkerDeliveryAuthor::User { user_id } => SessionDeliveryAuthor::User { user_id },
                WorkerDeliveryAuthor::Agent { agent_id } => {
                    SessionDeliveryAuthor::Agent { agent_id }
                }
            };
            EmbeddedDeliveryAttribution {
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
        }))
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
