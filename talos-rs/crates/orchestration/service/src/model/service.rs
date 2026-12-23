use crate::{Actor, ServiceResult, TalosService};
use talos_types::{ModelListRequest, ModelListResponse};
impl TalosService {
    pub async fn list_models(
        &self,
        actor: &Actor,
        request: ModelListRequest,
    ) -> ServiceResult<ModelListResponse> {
        let node = request.node_id.as_deref();
        let environment = if request.provider_kind.is_some() {
            self.agent_management_environment(actor, node.unwrap_or(talos_types::LOCAL_COMPUTER_ID))
                .await?
        } else {
            self.worker_environment(actor, node).await?
        };
        environment
            .list_models(
                crate::access::worker_environment_context(actor),
                agent_protocol::ModelListParams {
                    agent_id: request.agent_id,
                    provider_kind: request.provider_kind,
                    refresh: request.refresh,
                },
            )
            .await
    }
}
