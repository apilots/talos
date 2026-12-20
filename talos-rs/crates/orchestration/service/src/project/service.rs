use std::path::PathBuf;
use std::sync::Arc;

use agent_protocol::{
    ProjectDetails, ProjectKey, ProjectRename, WorkerEnvironment, WorkerEnvironmentContext,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::project::{ProjectRecord, ProjectStore};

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
        worker: &dyn WorkerEnvironment,
        context: WorkerEnvironmentContext,
        p: ProjectRecord,
        rename: Option<String>,
    ) -> TalosResult<ProjectRecord> {
        if p.retiring || context.user_id != p.user_id {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Project not found.",
            ));
        }
        let mut details = worker
            .read_project(
                context.clone(),
                ProjectKey {
                    project_id: p.project_id.clone(),
                },
            )
            .await?;
        if let Some(name) = rename {
            details = worker
                .rename_project(
                    context,
                    ProjectRename {
                        project_id: p.project_id.clone(),
                        name,
                    },
                )
                .await?;
        }
        Self::apply_details(store, p, details).await
    }

    pub(crate) async fn list_details(
        &self,
        worker: &dyn WorkerEnvironment,
        context: WorkerEnvironmentContext,
        bindings: Vec<ProjectRecord>,
    ) -> TalosResult<Vec<ProjectRecord>> {
        let ids = bindings.iter().map(|p| p.project_id.clone()).collect();
        let response = worker
            .list_project_details(context, agent_protocol::ProjectListQuery { ids })
            .await?;
        let mut details: std::collections::HashMap<_, _> = response
            .projects
            .into_iter()
            .map(|p| (p.project_id.clone(), p))
            .collect();
        let mut result = Vec::new();
        for project in bindings {
            match details.remove(&project.project_id) {
                Some(row) => result
                    .push(Self::apply_details(self.project_store.as_ref(), project, row).await?),
                None if project.pending => continue,
                None => {
                    return Err(TalosError::new(
                        ErrorCode::ResourceNotFound,
                        "Project not found.",
                    ))
                }
            }
        }
        Ok(result)
    }

    async fn apply_details(
        store: &dyn ProjectStore,
        mut p: ProjectRecord,
        details: ProjectDetails,
    ) -> TalosResult<ProjectRecord> {
        if details.project_id != p.project_id
            || !std::path::Path::new(&details.directory).is_absolute()
        {
            return Err(TalosError::internal(
                "Invalid project response from Computer.",
            ));
        }
        if p.pending {
            store.confirm_project(&p).await?;
            p.pending = false;
        }
        p.name = details.name;
        p.directory = details.directory.into();
        p.created_at = details.created_at;
        p.updated_at = details.updated_at;
        Ok(p)
    }

    pub(crate) async fn create_project(
        &self,
        worker: &dyn WorkerEnvironment,
        context: WorkerEnvironmentContext,
        name: String,
        directory: PathBuf,
        node_id: String,
    ) -> TalosResult<ProjectRecord> {
        let now = chrono::Utc::now().timestamp_millis();
        let id = uuid::Uuid::now_v7().to_string();
        self.project_store
            .reserve_project(&id, &context.user_id, &node_id)
            .await?;
        let p = ProjectRecord {
            project_id: id.clone(),
            user_id: context.user_id.clone(),
            execution_node_id: node_id,
            name,
            directory,
            created_at: now,
            updated_at: now,
            status: Default::default(),
            session_count: 0,
            pending: true,
            retiring: false,
        };
        let result = async {
            let directory = p
                .directory
                .to_str()
                .ok_or_else(|| TalosError::internal("Invalid project path"))?
                .to_owned();
            let details = worker
                .import_project(
                    context,
                    ProjectDetails {
                        project_id: p.project_id.clone(),
                        name: p.name.clone(),
                        directory: directory.clone(),
                        created_at: p.created_at,
                        updated_at: p.updated_at,
                    },
                )
                .await?;
            if details.project_id != p.project_id || details.directory != directory {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Project receipt mismatch.",
                ));
            }
            self.project_store.confirm_project(&p).await?;
            let mut p = p;
            p.pending = false;
            p.name = details.name;
            p.directory = details.directory.into();
            p.created_at = details.created_at;
            p.updated_at = details.updated_at;
            Ok(p)
        }
        .await;
        if let Err(e) = &result {
            if e.is_code(ErrorCode::Conflict) || e.is_code(ErrorCode::InvalidRequest) {
                self.project_store.delete_project(&id).await?;
            }
        }
        result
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
        self.project_store.begin_retirement(id).await?;
        self.project_store.delete_project(id).await
    }

    pub(crate) async fn delete_project(
        &self,
        worker: &dyn WorkerEnvironment,
        context: WorkerEnvironmentContext,
        p: ProjectRecord,
    ) -> TalosResult<()> {
        let id = p.project_id.clone();
        if !p.retiring {
            self.details(worker, context.clone(), p, None).await?;
            self.project_store.begin_retirement(&id).await?;
        }
        worker
            .retire_project(
                context,
                ProjectKey {
                    project_id: id.clone(),
                },
            )
            .await?;
        self.project_store.delete_project(&id).await
    }
}
