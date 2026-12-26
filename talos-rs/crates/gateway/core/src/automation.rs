//! Thin authenticated automation adaptation through the original Service.
use crate::Gateway;
use talos_error::TalosResult;
use talos_service::Actor;
impl Gateway {
    /// The embedded foreground owner needs the assigned ID even for immediate dispatch.
    pub async fn add_queued_message_with_receipt(
        &self,
        actor: &Actor,
        request: talos_types::MessageQueueAddRequest,
    ) -> TalosResult<(talos_types::MessageQueue, String)> {
        self.service
            .add_queued_message_with_receipt(actor, request)
            .await
    }

    /// An explicit local foreground command advances only the object it started.
    pub async fn advance_foreground_automation(
        &self,
        actor: &Actor,
        session_id: &str,
        object: &talos_types::AutomationObjectRef,
    ) -> TalosResult<()> {
        self.service
            .advance_foreground_automation(actor, session_id, object)
            .await
    }

    pub async fn session_automation(
        &self,
        actor: &Actor,
        request: talos_types::SessionAutomationReadRequest,
    ) -> TalosResult<talos_types::SessionAutomationSnapshot> {
        self.service
            .session_automation(actor, &request.session_id)
            .await
    }
    pub async fn automation_command_catalog(
        &self,
        actor: &Actor,
        request: talos_types::AutomationCommandCatalogRequest,
    ) -> TalosResult<talos_types::AutomationCommandCatalogResponse> {
        let _ = (actor, request);
        Ok(talos_types::AutomationCommandCatalogResponse {
            data: talos_types::automation_command_catalog(),
        })
    }
    pub async fn resolve_automation_command(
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
