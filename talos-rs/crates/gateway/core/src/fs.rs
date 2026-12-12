use talos_error::TalosResult;
use talos_service::Actor;
use talos_types::{FsDirectoryReadRequest, FsDirectoryReadResponse};

use crate::gateway_service::ServiceGateway;

impl ServiceGateway {
    pub(crate) async fn read_fs_directory(
        &self,
        actor: &Actor,
        request: FsDirectoryReadRequest,
    ) -> TalosResult<FsDirectoryReadResponse> {
        let directory = self.service.read_fs_directory(actor, request).await?;
        Ok(FsDirectoryReadResponse { directory })
    }
}
