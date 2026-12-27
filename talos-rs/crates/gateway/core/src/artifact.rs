use crate::Gateway;
use talos_error::TalosResult;
use talos_service::{file::Publisher, Actor, FileByteStream};
use talos_types::{ArtifactPublishRequest, ArtifactPublishResponse};

impl Gateway {
    pub async fn publish_artifact(
        &self,
        actor: &Actor,
        request: ArtifactPublishRequest,
        body: FileByteStream,
    ) -> TalosResult<ArtifactPublishResponse> {
        self.service
            .publish_artifact(Publisher::User(actor), request, body)
            .await
    }

    /// Private Server listener only. The trusted principal never enters user dispatch.
    pub async fn publish_system_artifact(
        &self,
        host_id: &str,
        request: ArtifactPublishRequest,
        body: FileByteStream,
    ) -> TalosResult<ArtifactPublishResponse> {
        self.service
            .publish_artifact(Publisher::LocalServer(host_id), request, body)
            .await
    }
}
