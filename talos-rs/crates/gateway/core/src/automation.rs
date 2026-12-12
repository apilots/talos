//! Thin authenticated automation adaptation through the original Service.
use crate::ServiceGateway;
use talos_error::TalosResult;
use talos_service::Actor;
impl ServiceGateway {
    pub(crate) async fn session_automation(
        &self,
        actor: &Actor,
        request: talos_types::SessionAutomationReadRequest,
    ) -> TalosResult<talos_types::SessionAutomationSnapshot> {
        self.service
            .session_automation(actor, &request.session_id)
            .await
    }
    pub(crate) async fn automation_command_catalog(
        &self,
        actor: &Actor,
        request: talos_types::AutomationCommandCatalogRequest,
    ) -> TalosResult<talos_types::AutomationCommandCatalogResponse> {
        let _ = (actor, request);
        Ok(talos_types::AutomationCommandCatalogResponse {
            data: talos_types::automation_command_catalog(),
        })
    }
    pub(crate) async fn resolve_automation_command(
        &self,
        actor: &Actor,
        request: talos_types::AutomationCommandResolveRequest,
    ) -> TalosResult<talos_types::AutomationCommandResolveResponse> {
        let _ = actor;
        Ok(talos_types::AutomationCommandResolveResponse {
            command: talos_types::resolve_automation_command(&request.text)?,
        })
    }
}
