use super::super::mapping::project_info_from_record;
use super::{ServiceResult, TalosService};
use crate::Actor;
use agent_protocol::WorkerEnvironment;
use std::sync::Arc;
use talos_types::*;

impl TalosService {
    pub(crate) async fn worker_environment(
        &self,
        actor: &Actor,
        node_id: Option<&str>,
    ) -> ServiceResult<Arc<dyn WorkerEnvironment>> {
        let node = self
            .connect_selected_computer(actor, node_id.unwrap_or("embedded"))
            .await?;
        self.access.worker_environment(actor, &node).await
    }
    pub(super) async fn active_worker_environment(
        &self,
        actor: &Actor,
        node_id: Option<&str>,
    ) -> ServiceResult<(
        Option<tokio::sync::OwnedRwLockReadGuard<()>>,
        Arc<dyn WorkerEnvironment>,
    )> {
        let node = self
            .connect_selected_computer(actor, node_id.unwrap_or("embedded"))
            .await?;
        let admission = self.nodes.acquire_managed_worker(actor, &node).await?;
        let environment = self.access.worker_environment(actor, &node).await?;
        Ok((admission, environment))
    }
    pub async fn workspace_info(
        &self,
        actor: &Actor,
        request: WorkspaceInfoRequest,
    ) -> ServiceResult<WorkspaceInfoResponse> {
        self.worker_environment(actor, request.node_id.as_deref())
            .await?
            .workspace_info(crate::access::worker_environment_context(actor))
            .await
    }
    pub async fn list_projects(
        &self,
        actor: &Actor,
        mut request: ProjectListRequest,
    ) -> ServiceResult<Vec<ProjectInfo>> {
        if request
            .node_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Node ID cannot be empty",
            ));
        }
        if let Some(node) = request.node_id.take() {
            request.node_id = Some(self.resolve_computer_metadata_node(actor, &node).await?);
        }
        let projects = self.access.list_projects(actor).await?;
        let mut result = Vec::new();
        for project in projects {
            if request
                .node_id
                .as_ref()
                .is_none_or(|node_id| node_id == &project.execution_node_id)
            {
                let pending = project.pending;
                let project = match self.access.resolve_project(actor, project, None).await {
                    Err(error)
                        if pending && error.is_code(talos_error::ErrorCode::ResourceNotFound) =>
                    {
                        continue
                    }
                    other => other?,
                };
                result.push(self.project_metadata_for_client(actor, project).await?);
            }
        }
        result.sort_by_key(|p| std::cmp::Reverse(p.created_at));
        Ok(result)
    }
    pub async fn get_project(&self, actor: &Actor, project_id: &str) -> ServiceResult<ProjectInfo> {
        let project = self.access.get_project(actor, project_id).await?;
        self.project_metadata_for_client(actor, project).await
    }
    pub async fn create_project(
        &self,
        actor: &Actor,
        mut request: ProjectCreateRequest,
    ) -> ServiceResult<ProjectInfo> {
        request.node_id = Some(
            self.connect_selected_computer(actor, request.node_id.as_deref().unwrap_or("embedded"))
                .await?,
        );
        let project = self.access.create_project(actor, request).await?;
        self.project_metadata_for_client(actor, project).await
    }
    pub async fn patch_project(
        &self,
        actor: &Actor,
        project_id: &str,
        patch: ProjectPatch,
    ) -> ServiceResult<ProjectInfo> {
        let project = self.access.patch_project(actor, project_id, patch).await?;
        self.project_metadata_for_client(actor, project).await
    }
    pub async fn delete_project(&self, actor: &Actor, project_id: &str) -> ServiceResult<()> {
        if self
            .access
            .delete_removed_project(actor, project_id)
            .await?
        {
            return Ok(());
        }
        self.files
            .ensure_project_has_no_files(actor, project_id)
            .await?;
        self.access.delete_project(actor, project_id).await
    }
    async fn project_metadata_for_client(
        &self,
        actor: &Actor,
        project: talos_store::project::ProjectRecord,
    ) -> ServiceResult<ProjectInfo> {
        self.project_for_client(actor, project_info_from_record(project))
            .await
    }
    pub async fn read_fs_directory(
        &self,
        actor: &Actor,
        mut request: FsDirectoryReadRequest,
    ) -> ServiceResult<FsDirectorySnapshot> {
        let (_admission, environment) = if request.wake_if_sleeping.take() == Some(true) {
            self.active_worker_environment(actor, request.node_id.as_deref())
                .await?
        } else {
            (
                None,
                self.worker_environment(actor, request.node_id.as_deref())
                    .await?,
            )
        };
        environment
            .read_directory(crate::access::worker_environment_context(actor), request)
            .await
    }
    pub async fn create_fs_directory(
        &self,
        actor: &Actor,
        request: FsDirectoryCreateRequest,
    ) -> ServiceResult<FsDirectoryCreateResponse> {
        let (_admission, environment) = self
            .active_worker_environment(actor, request.node_id.as_deref())
            .await?;
        environment
            .create_directory(crate::access::worker_environment_context(actor), request)
            .await
    }
}
