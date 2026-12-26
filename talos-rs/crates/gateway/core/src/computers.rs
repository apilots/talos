use crate::Gateway;
use talos_error::TalosResult;
use talos_service::Actor;

impl Gateway {
    /// Desktop IPC only. The host resolves the public alias before dispatch.
    pub async fn open_desktop_browser(
        &self,
        actor: &Actor,
        local_alias: &str,
        computer_id: Option<&str>,
        node_id: Option<&str>,
    ) -> TalosResult<talos_types::BrowserSnapshot> {
        self.service
            .open_desktop_browser(actor, local_alias, computer_id, node_id)
            .await
    }

    pub async fn local_computer(
        &self,
        actor: &Actor,
    ) -> TalosResult<talos_types::LocalComputerResponse> {
        self.service.local_computer(actor).await
    }

    pub async fn consume_desktop_ticket(
        &self,
        actor: &Actor,
        ticket: String,
        expected_stream: Option<&str>,
    ) -> TalosResult<talos_service::DesktopTransport> {
        self.service
            .consume_desktop_ticket(actor, ticket, expected_stream)
            .await
    }

    pub async fn delete_computer(
        &self,
        actor: &Actor,
        request: talos_types::DeleteComputerRequest,
    ) -> TalosResult<talos_types::DeleteComputerResponse> {
        self.service.nodes.delete_computer(actor, request).await
    }

    pub async fn create_computer(
        &self,
        actor: &Actor,
        request: talos_types::CreateNodeRequest,
    ) -> TalosResult<talos_types::CreatedNode> {
        self.service.nodes.create_node(actor, request).await
    }
    pub async fn rename_computer(
        &self,
        actor: &Actor,
        request: talos_types::RenameComputerRequest,
    ) -> TalosResult<talos_types::NodeInfo> {
        self.service.nodes.rename_computer(actor, request).await
    }
    pub async fn set_computer_status(
        &self,
        actor: &Actor,
        request: talos_types::SetComputerStatusRequest,
    ) -> TalosResult<talos_types::NodeInfo> {
        self.service.nodes.set_computer_status(actor, request).await
    }
    pub async fn rotate_computer_credential(
        &self,
        actor: &Actor,
        request: talos_types::RotateCredentialRequest,
    ) -> TalosResult<talos_types::NodeCredential> {
        self.service.nodes.rotate_credential(actor, request).await
    }
}
