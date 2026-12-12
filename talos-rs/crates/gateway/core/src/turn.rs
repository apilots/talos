use talos_error::TalosResult;
use talos_service::Actor;
use talos_types::{StartTurnRequest, StartTurnResponse};
use tracing::info;

use crate::gateway_service::ServiceGateway;

impl ServiceGateway {
    pub(crate) async fn start_turn(
        &self,
        actor: &Actor,
        source: talos_types::talos::SessionSource,
        request: StartTurnRequest,
        idempotency_key: Option<String>,
    ) -> TalosResult<StartTurnResponse> {
        info!(
            session_id = %request.session_id,
            input_items = request.input.content.len(),
            "starting turn through gateway"
        );
        self.service
            .start_turn(actor, source, request, idempotency_key)
            .await
    }
}
