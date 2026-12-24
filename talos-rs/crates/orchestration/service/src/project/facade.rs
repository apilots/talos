use crate::{Actor, ServiceResult, TalosService};
use talos_store::project::ProjectRecord;
use talos_types::*;

fn project_info_from_record(record: ProjectRecord) -> ProjectInfo {
    ProjectInfo {
        node_id: talos_types::LOCAL_COMPUTER_ID.to_owned(),
        project_id: record.project_id,
        name: record.name,
        directory: record.directory,
        status: record.status,
        created_at: record.created_at,
        updated_at: record.updated_at,
        session_count: record.session_count,
    }
}

impl TalosService {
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
        let projects = self
            .access
            .list_projects(actor, request.node_id.as_deref())
            .await?;
        let mut result = Vec::with_capacity(projects.len());
        for project in projects {
            result.push(self.project_metadata_for_client(actor, project).await?);
        }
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
            self.connect_selected_computer(
                actor,
                request.node_id.as_deref().unwrap_or(LOCAL_COMPUTER_ID),
            )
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
        self.access.delete_project(actor, project_id).await
    }

    async fn project_metadata_for_client(
        &self,
        actor: &Actor,
        project: ProjectRecord,
    ) -> ServiceResult<ProjectInfo> {
        self.project_for_client(actor, project_info_from_record(project))
            .await
    }
}
