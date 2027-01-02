use crate::{Actor, ServiceResult, TalosService};
use talos_types::{ModelListRequest, ModelListResponse};
impl TalosService {
    pub async fn list_models(
        &self,
        actor: &Actor,
        request: ModelListRequest,
    ) -> ServiceResult<ModelListResponse> {
        validate_selection(request.provider_kind, request.agent_id.as_deref())?;
        let node = request.node_id.as_deref();
        let environment = if request.agent_id.is_none() {
            self.agent_management_environment(actor, node.unwrap_or(talos_types::LOCAL_COMPUTER_ID))
                .await?
        } else {
            self.local_environment(actor, node).await?
        };
        environment
            .list_models(
                crate::access::environment_context(actor),
                agent_protocol::ModelListParams {
                    provider_kind: request.provider_kind,
                    agent_id: request.agent_id,
                    refresh: request.refresh,
                    prewarm: request.prewarm,
                },
            )
            .await
    }
}

pub(crate) fn validate_selection(
    provider_kind: Option<talos_types::AgentProviderKind>,
    agent_id: Option<&str>,
) -> ServiceResult<()> {
    if provider_kind.is_some() && agent_id.is_some() {
        return Err(talos_error::TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Specify either providerKind or agentId, not both.",
        ));
    }
    Ok(())
}
