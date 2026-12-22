use std::path::PathBuf;
use std::sync::Arc;

use agent_protocol::{WorkerEnvironment, WorkerEnvironmentContext};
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

    pub(crate) async fn list_projects(
        &self,
        owner: &str,
        node: Option<&str>,
    ) -> TalosResult<Vec<ProjectRecord>> {
        self.project_store.list_projects(owner, node).await
    }

    pub(crate) async fn get_project(&self, project_id: &str) -> TalosResult<Option<ProjectRecord>> {
        self.project_store.get_project(project_id).await
    }

    pub(crate) async fn resolve(
        store: &dyn ProjectStore,
        _worker: &dyn WorkerEnvironment,
        context: WorkerEnvironmentContext,
        p: ProjectRecord,
        rename: Option<String>,
    ) -> TalosResult<ProjectRecord> {
        if p.retiring
            || p.pending
            || context.user_id != p.user_id
            || p.directory.as_os_str().is_empty()
        {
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

    pub(crate) async fn list_details(
        &self,
        _worker: &dyn WorkerEnvironment,
        _context: WorkerEnvironmentContext,
        bindings: Vec<ProjectRecord>,
    ) -> TalosResult<Vec<ProjectRecord>> {
        Ok(bindings
            .into_iter()
            .filter(|p| !p.pending && !p.retiring && !p.directory.as_os_str().is_empty())
            .collect())
    }

    pub(crate) async fn create_project(
        &self,
        _worker: &dyn WorkerEnvironment,
        context: WorkerEnvironmentContext,
        name: String,
        directory: PathBuf,
        node_id: String,
    ) -> TalosResult<ProjectRecord> {
        if node_id == "embedded" {
            talos_types::validate_project_directory(&directory)?;
        } else if !directory.is_absolute() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                format!(
                    "project directory must be an absolute path: {}",
                    directory.display()
                ),
            ));
        }
        let now = chrono::Utc::now().timestamp_millis();
        let id = uuid::Uuid::now_v7().to_string();
        self.project_store
            .create_project(&id, &context.user_id, &node_id, &name, &directory, now)
            .await
    }

    pub(crate) async fn details(
        &self,
        worker: &dyn WorkerEnvironment,
        context: WorkerEnvironmentContext,
        p: ProjectRecord,
        rename: Option<String>,
    ) -> TalosResult<ProjectRecord> {
        Self::resolve(self.project_store.as_ref(), worker, context, p, rename).await
    }

    pub(crate) async fn remove_binding(&self, id: &str) -> TalosResult<()> {
        let project =
            self.project_store.get_project(id).await?.ok_or_else(|| {
                TalosError::new(ErrorCode::ResourceNotFound, "Project not found.")
            })?;
        self.project_store
            .delete_project(id, &project.user_id)
            .await
    }

    pub(crate) async fn delete_project(
        &self,
        _worker: &dyn WorkerEnvironment,
        context: WorkerEnvironmentContext,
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
