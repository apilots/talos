//! Reserve Kernel sends directly on the local Worker without product callbacks.
use talos_agent_store::{
    WorkerDeliveryInput, WorkerDeliveryReceiptStatus, WorkerDeliveryRequester,
    WorkerDeliveryReservationRequest,
};
use talos_error::{TalosError, TalosResult};

use talos_types::{
    SandboxApprovalDecision, SessionSendInput, SessionToolSendPolicy, SessionToolSendRequest,
    SessionToolSendResult,
};

impl super::WorkerSessionToolControl {
    pub(super) async fn send_local(
        &self,
        request: SessionToolSendRequest,
    ) -> TalosResult<SessionToolSendResult> {
        if request.policy == SessionToolSendPolicy::Deny {
            return Err(TalosError::authorization_denied());
        }
        let store = &self.store;
        super::caller_generation(store, &request.caller, &request.user_id).await?;
        let origin = store.session_send_causal_origin(&request.caller).await?;
        let reservation = WorkerDeliveryReservationRequest {
            requester: WorkerDeliveryRequester::Tool {
                user_id: request.user_id,
                caller: request.caller,
                call_id: request.call_id,
                causal_origin: origin,
            },
            target_session_id: request.session_id,
            input: match request.input {
                SessionSendInput::Text { text } => WorkerDeliveryInput::Text { text },
                SessionSendInput::Forward { turn, message_id } => WorkerDeliveryInput::Forward {
                    source_turn: turn,
                    message_id,
                },
            },
            authorization_boundary: None,
        };
        let token = match request.approval.as_ref() {
            Some(approval) if approval.decision == SandboxApprovalDecision::AllowOnce => {
                Some(approval.request_fingerprint.as_str())
            }
            Some(_) => return Err(TalosError::authorization_denied()),
            None if request.policy == SessionToolSendPolicy::RequireConfirmation => {
                return Ok(SessionToolSendResult::RequiresConfirmation {
                    request_fingerprint: store
                        .prepare_session_send_confirmation(&reservation)
                        .await?,
                });
            }
            None => None,
        };
        let limits = self
            .config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .agent
            .session_delivery;
        let receipt = store
            .reserve_confirmed_tool_delivery(&reservation, limits, token)
            .await?;
        if matches!(receipt.status, WorkerDeliveryReceiptStatus::Pending) {
            self.drain.notify_session_ready(&receipt.target_session_id);
        }
        Ok(SessionToolSendResult::Sent(
            crate::session_delivery_client::receipt_to_send_response(receipt),
        ))
    }
}
