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
        let project = self.project_record(actor, project_id).await?;
        self.project_metadata_for_client(actor, project).await
    }

    pub async fn create_project(
        &self,
        actor: &Actor,
        request: ProjectCreateRequest,
    ) -> ServiceResult<ProjectInfo> {
        let node = self
            .connect_selected_computer(
                actor,
                request.node_id.as_deref().unwrap_or(LOCAL_COMPUTER_ID),
            )
            .await?;
        let environment = self.access.local_environment(actor, &node).await?;
        let directory = environment
            .validate_project_directory(
                crate::access::environment_context(actor),
                request.directory,
            )
            .await?;
        validate_project_directory(&directory)?;
        let id = uuid::Uuid::now_v7().to_string();
        let project = self
            .projects
            .create_project(
                &id,
                &actor.user_id,
                &request.name,
                &directory,
                chrono::Utc::now().timestamp_millis(),
            )
            .await?;
        self.project_metadata_for_client(actor, project).await
    }

    pub async fn patch_project(
        &self,
        actor: &Actor,
        project_id: &str,
        patch: ProjectPatch,
    ) -> ServiceResult<ProjectInfo> {
        let project = self.project_record(actor, project_id).await?;
        let project = match patch.name {
            Some(name) => {
                self.projects
                    .rename_project(
                        &project.project_id,
                        &actor.user_id,
                        &name,
                        chrono::Utc::now().timestamp_millis(),
                    )
                    .await?
            }
            None => project,
        };
        self.project_metadata_for_client(actor, project).await
    }

    pub async fn delete_project(&self, actor: &Actor, project_id: &str) -> ServiceResult<()> {
        let project = self.access.ensure_project_access(actor, project_id).await?;
        self.projects
            .delete_project(&project.project_id, &actor.user_id)
            .await
    }

    pub(crate) async fn project_record(
        &self,
        actor: &Actor,
        project_id: &str,
    ) -> ServiceResult<ProjectRecord> {
        let project = self.access.ensure_project_access(actor, project_id).await?;
        if project.directory.as_os_str().is_empty() {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                "Project not found.",
            ));
        }
        Ok(project)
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

#[cfg(test)]
#[path = "project_lifecycle_tests.rs"]
mod lifecycle_tests;
