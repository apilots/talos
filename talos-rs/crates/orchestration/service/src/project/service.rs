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
    deletions: Arc<agent_protocol::NodeAdmissionGates>,
}

impl ProjectService {
    pub(crate) fn new(project_store: Arc<dyn ProjectStore>) -> Self {
        Self {
            project_store,
            deletions: Default::default(),
        }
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
        self.reconcile(worker, context, bindings, None).await
    }

    async fn reconcile(
        &self,
        worker: &dyn WorkerEnvironment,
        context: WorkerEnvironmentContext,
        bindings: Vec<ProjectRecord>,
        failed_import: Option<&str>,
    ) -> TalosResult<Vec<ProjectRecord>> {
        // Another Server sharing this database may still be importing a new reservation.
        // Allow twice the 10s environment mutation timeout after a process crash.
        let cutoff = chrono::Utc::now().timestamp() - 20;
        let interrupted_ids = bindings
            .iter()
            .filter(|p| {
                p.pending
                    && (failed_import == Some(p.project_id.as_str())
                        || uuid::Uuid::parse_str(&p.project_id)
                            .ok()
                            .and_then(|id| id.get_timestamp())
                            .is_some_and(|t| (t.to_unix().0 as i64) < cutoff))
            })
            .map(|p| p.project_id.clone())
            .collect();
        let ids = bindings.iter().map(|p| p.project_id.clone()).collect();
        let response = worker
            .list_project_details(
                context,
                agent_protocol::ProjectListQuery {
                    ids,
                    interrupted_ids,
                },
            )
            .await?;
        let fenced: std::collections::HashSet<_> = response.fenced_ids.into_iter().collect();
        let mut details: std::collections::HashMap<_, _> = response
            .projects
            .into_iter()
            .map(|p| (p.project_id.clone(), p))
            .collect();
        let mut result = Vec::new();
        for project in bindings {
            match details.remove(&project.project_id) {
                Some(row) => {
                    let mut project =
                        Self::apply_details(self.project_store.as_ref(), project, row).await?;
                    if project.retiring {
                        project.status.state = talos_types::ProjectStatusState::Missing;
                    }
                    result.push(project);
                }
                None if project.pending => {
                    if fenced.contains(&project.project_id) {
                        self.project_store
                            .discard_pending_project(&project.project_id)
                            .await?;
                    }
                }
                // A lost deletion reply can leave only the binding. Keep an
                // explicit retry target without storing or inventing details.
                None => {
                    let mut project = project;
                    project.name = project.project_id.clone();
                    project.status.state = talos_types::ProjectStatusState::Missing;
                    result.push(project);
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
        let path = directory
            .to_str()
            .ok_or_else(|| TalosError::internal("Invalid project path"))?
            .to_owned();
        let pending = self
            .project_store
            .pending_projects(&context.user_id, &node_id)
            .await?;
        if !pending.is_empty() {
            let recovered = self.list_details(worker, context.clone(), pending).await?;
            if let Some(project) = recovered
                .into_iter()
                .find(|p| p.directory == directory && p.name == name)
            {
                return Ok(project);
            }
        }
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
        let details = ProjectDetails {
            project_id: id.clone(),
            name: p.name.clone(),
            directory: path.clone(),
            created_at: now,
            updated_at: now,
        };
        let error = match worker.import_project(context.clone(), details).await {
            Ok(details) if details.project_id == id && details.directory == path => {
                return Self::apply_details(self.project_store.as_ref(), p, details).await;
            }
            Ok(_) => TalosError::new(ErrorCode::Conflict, "Project receipt mismatch."),
            Err(error)
                if matches!(
                    error.error_code(),
                    ErrorCode::Conflict | ErrorCode::InvalidRequest
                ) =>
            {
                self.project_store.discard_pending_project(&id).await?;
                return Err(error);
            }
            Err(error) => error,
        };
        // Recheck an ambiguous or mismatched reply by the original binding ID.
        // An unreachable owner leaves the reservation for the next list/create.
        match self.reconcile(worker, context, vec![p], Some(&id)).await {
            Ok(mut recovered) => recovered
                .pop()
                .filter(|p| p.directory == std::path::Path::new(&path))
                .ok_or(error),
            Err(_) => Err(error),
        }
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
        let id = p.project_id;
        let _guard = self
            .deletions
            .for_node(&id)
            .try_write_owned()
            .map_err(|_| {
                TalosError::new(
                    ErrorCode::Conflict,
                    "Project deletion is already in progress.",
                )
            })?;
        self.project_store.begin_retirement(&id).await?;
        if let Err(error) = worker
            .retire_project(
                context,
                ProjectKey {
                    project_id: id.clone(),
                },
            )
            .await
        {
            // Only a definitive refusal can unfreeze the binding. A lost reply
            // may follow a committed retirement, which must remain retryable.
            if error.is_code(ErrorCode::Conflict) {
                self.project_store.cancel_retirement(&id).await?;
            }
            return Err(error);
        }
        self.project_store.delete_project(&id).await
    }
}
