use std::path::PathBuf;
use std::sync::Arc;

use agent_protocol::EnvironmentContext;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::project::{ProjectRecord, ProjectStore};

/// Orchestrates project metadata and ownership directly over [`ProjectStore`].
#[derive(Clone)]
pub(crate) struct ProjectService {
    project_store: Arc<dyn ProjectStore>,
}

impl ProjectService {
    pub(crate) fn new(project_store: Arc<dyn ProjectStore>) -> Self {
        Self { project_store }
    }

    pub(crate) async fn list_projects(&self, owner: &str) -> TalosResult<Vec<ProjectRecord>> {
        self.project_store.list_projects(owner).await
    }

    pub(crate) async fn get_project(&self, project_id: &str) -> TalosResult<Option<ProjectRecord>> {
        self.project_store.get_project(project_id).await
    }

    pub(crate) async fn resolve(
        store: &dyn ProjectStore,
        context: EnvironmentContext,
        p: ProjectRecord,
        rename: Option<String>,
    ) -> TalosResult<ProjectRecord> {
        if context.user_id != p.user_id || p.directory.as_os_str().is_empty() {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Project not found.",
            ));
        }
        if let Some(name) = rename {
            let now = chrono::Utc::now().timestamp_millis();
            return store
                .rename_project(&p.project_id, &context.user_id, &name, now)
                .await;
        }
        Ok(p)
    }

    pub(crate) async fn create_project(
        &self,
        context: EnvironmentContext,
        name: String,
        directory: PathBuf,
    ) -> TalosResult<ProjectRecord> {
        talos_types::validate_project_directory(&directory)?;
        let now = chrono::Utc::now().timestamp_millis();
        let id = uuid::Uuid::now_v7().to_string();
        self.project_store
            .create_project(&id, &context.user_id, &name, &directory, now)
            .await
    }

    pub(crate) async fn details(
        &self,
        context: EnvironmentContext,
        p: ProjectRecord,
        rename: Option<String>,
    ) -> TalosResult<ProjectRecord> {
        Self::resolve(self.project_store.as_ref(), context, p, rename).await
    }

    pub(crate) async fn delete_project(
        &self,
        context: EnvironmentContext,
        p: ProjectRecord,
    ) -> TalosResult<()> {
        if context.user_id != p.user_id {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Project not found.",
            ));
        }
        self.project_store
            .delete_project(&p.project_id, &context.user_id)
            .await
    }
}
