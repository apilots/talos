use talos_error::TalosResult;
use talos_service::Actor;
use talos_types::{FsDirectoryReadRequest, FsDirectoryReadResponse};

use crate::Gateway;

impl Gateway {
    /// Private listener only. Never expose the system caller through the RPC manifest.
    pub async fn manage_system_worktree(
        &self,
        host_id: &str,
        request: talos_types::GitWorktreeRequest,
    ) -> TalosResult<talos_types::GitWorktreeResponse> {
        self.service.manage_system_worktree(host_id, request).await
    }

    pub async fn read_fs_directory(
        &self,
        actor: &Actor,
        request: FsDirectoryReadRequest,
    ) -> TalosResult<FsDirectoryReadResponse> {
        let directory = self.service.read_fs_directory(actor, request).await?;
        Ok(FsDirectoryReadResponse { directory })
    }
}
