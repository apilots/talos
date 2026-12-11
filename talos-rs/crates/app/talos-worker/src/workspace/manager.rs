//! Worker-local workspace, memory, skill and filesystem management.
use super::fs::FsService;
use agent_protocol::{AgentFuture, WorkerEnvironmentContext};
use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
};
use talos_config::Config;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::*;

pub struct Workspace {
    pub(crate) worktrees: Option<Arc<super::WorkerWorktreeService>>,
    config: Arc<RwLock<Config>>,
    preview_roots: super::fs::preview::PreviewRoots,
    home: Option<PathBuf>,
    pub(crate) workspace_memory: Arc<super::UserWorkspaceMemoryService>,
    pub(crate) memory_service: Option<super::MemoryService>,
    pub(crate) plugins: Option<crate::manager::plugins::PluginManagerService>,
}

impl Workspace {
    pub(crate) fn new(config: Arc<RwLock<Config>>, home: Option<PathBuf>) -> Self {
        Self {
            config,
            home,
            worktrees: None,
            preview_roots: Default::default(),
            workspace_memory: Arc::new(super::UserWorkspaceMemoryService::new()),
            memory_service: None,
            plugins: None,
        }
    }
    pub fn memory(
        &self,
        context: &WorkerEnvironmentContext,
    ) -> TalosResult<crate::workspace::MemoryService> {
        self.memory_service
            .as_ref()
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Worker Memory service is unavailable",
                )
            })?
            .with_config(self.workspace_config(context)?)
    }
    pub fn skills(
        &self,
        context: &WorkerEnvironmentContext,
    ) -> TalosResult<crate::workspace::SkillsService> {
        crate::manager::actor(context)?;
        let plugins = self.plugins.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker Skills service is unavailable",
            )
        })?;
        Ok(crate::workspace::SkillsService::new(
            self.snapshot().agent.kernel.skills,
            plugins.clone(),
        ))
    }
    fn workspace_config(&self, context: &WorkerEnvironmentContext) -> TalosResult<Config> {
        crate::manager::actor(context)?;
        let mut config = self.snapshot();
        if let Some(id) = &context.workspace_id {
            config.resolve_workspace(id, &context.user_id)?;
            config.workspaces.default_workspace_id = id.clone();
        }
        Ok(config)
    }
    pub fn docs(
        &self,
        context: &WorkerEnvironmentContext,
    ) -> TalosResult<crate::workspace::WorkspaceDocService> {
        Ok(
            crate::workspace::WorkspaceDocService::new(self.workspace_config(context)?)
                .with_user_workspace_memory(self.workspace_memory.clone()),
        )
    }
    fn snapshot(&self) -> Config {
        self.config
            .read()
            .expect("Worker config lock poisoned")
            .clone()
    }
    fn fs(&self) -> FsService {
        FsService::new(self.snapshot().fs.directory_picker, self.home.clone())
    }

    pub fn list_memory_files(
        &self,
        context: WorkerEnvironmentContext,
        params: MemoryFileListRequest,
    ) -> AgentFuture<'_, TalosResult<MemoryFileListResponse>> {
        Box::pin(async move {
            self.memory(&context)?
                .list_files_with_request(&crate::manager::actor(&context)?, params)
                .await
        })
    }
    pub fn read_memory_file(
        &self,
        context: WorkerEnvironmentContext,
        params: MemoryFileReadRequest,
    ) -> AgentFuture<'_, TalosResult<MemoryFileReadResponse>> {
        Box::pin(async move {
            Ok(MemoryFileReadResponse {
                file: self
                    .memory(&context)?
                    .read_file_with_request(&crate::manager::actor(&context)?, params)
                    .await?,
            })
        })
    }
    pub fn write_memory_file(
        &self,
        context: WorkerEnvironmentContext,
        params: MemoryFileWriteRequest,
    ) -> AgentFuture<'_, TalosResult<MemoryFileWriteResponse>> {
        Box::pin(async move {
            Ok(MemoryFileWriteResponse {
                file: self
                    .memory(&context)?
                    .write_file_with_request(&crate::manager::actor(&context)?, params)
                    .await?,
            })
        })
    }
    pub fn search_memory(
        &self,
        context: WorkerEnvironmentContext,
        params: MemorySearchRequest,
    ) -> AgentFuture<'_, TalosResult<MemorySearchResponse>> {
        Box::pin(async move {
            self.memory(&context)?
                .search(&crate::manager::actor(&context)?, params)
                .await
        })
    }
    pub fn get_memory(
        &self,
        context: WorkerEnvironmentContext,
        params: MemoryGetRequest,
    ) -> AgentFuture<'_, TalosResult<MemoryGetResponse>> {
        Box::pin(async move {
            self.memory(&context)?
                .get(&crate::manager::actor(&context)?, params)
                .await
        })
    }
    pub fn list_skills(
        &self,
        context: WorkerEnvironmentContext,
        params: SkillsListRequest,
    ) -> AgentFuture<'_, TalosResult<SkillsListResponse>> {
        Box::pin(async move { self.skills(&context)?.list_with_request(params) })
    }
    pub fn refresh_skills(
        &self,
        context: WorkerEnvironmentContext,
        params: SkillsRefreshRequest,
    ) -> AgentFuture<'_, TalosResult<SkillsListResponse>> {
        Box::pin(async move { self.skills(&context)?.refresh_with_request(params) })
    }
    pub fn suggest_skills(
        &self,
        context: WorkerEnvironmentContext,
        params: SkillsSuggestRequest,
    ) -> AgentFuture<'_, TalosResult<SkillsSuggestResponse>> {
        Box::pin(async move { self.skills(&context)?.suggest_with_request(params) })
    }
    pub fn read_skill(
        &self,
        context: WorkerEnvironmentContext,
        params: SkillsReadRequest,
    ) -> AgentFuture<'_, TalosResult<SkillsReadResponse>> {
        Box::pin(async move {
            Ok(SkillsReadResponse {
                document: self.skills(&context)?.read_with_request(params)?,
            })
        })
    }
    pub fn resolve_skills(
        &self,
        context: WorkerEnvironmentContext,
        params: SkillsResolveRequest,
    ) -> AgentFuture<'_, TalosResult<SkillsResolveResponse>> {
        Box::pin(async move { self.skills(&context)?.resolve_with_request(params) })
    }
    pub fn list_workspace_docs(
        &self,
        context: WorkerEnvironmentContext,
        params: WorkspaceDocListRequest,
    ) -> AgentFuture<'_, TalosResult<WorkspaceDocListResponse>> {
        Box::pin(async move {
            self.docs(&context)?
                .list_docs_with_request(&crate::manager::actor(&context)?, params)
                .await
        })
    }
    pub fn read_workspace_doc(
        &self,
        context: WorkerEnvironmentContext,
        params: WorkspaceDocReadRequest,
    ) -> AgentFuture<'_, TalosResult<WorkspaceDocReadResponse>> {
        Box::pin(async move {
            Ok(WorkspaceDocReadResponse {
                doc: self
                    .docs(&context)?
                    .read_doc_with_request(&crate::manager::actor(&context)?, params)
                    .await?,
            })
        })
    }
    pub fn write_workspace_doc(
        &self,
        context: WorkerEnvironmentContext,
        params: WorkspaceDocWriteRequest,
    ) -> AgentFuture<'_, TalosResult<WorkspaceDocWriteResponse>> {
        Box::pin(async move {
            Ok(WorkspaceDocWriteResponse {
                doc: self
                    .docs(&context)?
                    .write_doc_with_request(&crate::manager::actor(&context)?, params)
                    .await?,
            })
        })
    }
    pub fn workspace_info(
        &self,
        context: WorkerEnvironmentContext,
    ) -> AgentFuture<'_, TalosResult<WorkspaceInfoResponse>> {
        Box::pin(async move {
            crate::manager::actor(&context)?;
            let config = self.snapshot();
            let id = context
                .workspace_id
                .as_deref()
                .unwrap_or_else(|| config.default_workspace_id());
            let workspace = config.resolve_workspace(id, &context.user_id)?;
            Ok(WorkspaceInfoResponse {
                workspace_id: workspace.workspace_id,
                root_prefix: config
                    .workspaces
                    .root_prefix(&config.talos_paths(), id)?
                    .to_string_lossy()
                    .into_owned(),
                user_workspace_dir: workspace.root.to_string_lossy().into_owned(),
            })
        })
    }
    pub fn preview_resource(
        &self,
        context: WorkerEnvironmentContext,
        params: WorkerPreviewRequest,
    ) -> AgentFuture<'_, TalosResult<WorkerPreviewResponse>> {
        Box::pin(async move {
            crate::manager::actor(&context)?;
            self.preview_roots.operate(context.user_id, params).await
        })
    }
    pub fn read_directory(
        &self,
        context: WorkerEnvironmentContext,
        params: FsDirectoryReadRequest,
    ) -> AgentFuture<'_, TalosResult<FsDirectorySnapshot>> {
        Box::pin(async move {
            self.fs()
                .read_directory(&crate::manager::actor(&context)?, params.path)
                .await
        })
    }
    pub fn create_directory(
        &self,
        context: WorkerEnvironmentContext,
        params: FsDirectoryCreateRequest,
    ) -> AgentFuture<'_, TalosResult<FsDirectoryCreateResponse>> {
        Box::pin(async move {
            self.fs()
                .create_directory(
                    &crate::manager::actor(&context)?,
                    params.parent,
                    params.name,
                )
                .await
        })
    }
    pub fn git_checkout(
        &self,
        context: WorkerEnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, TalosResult<GitCheckoutResponse>> {
        Box::pin(async move {
            crate::manager::actor(&context)?;
            crate::workspace::fs::worktree::inspect(&directory).await
        })
    }
    pub fn worktree(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::WorktreeRequest,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::WorktreeUpdateStream>> {
        Box::pin(async move {
            crate::manager::actor(&context)?;
            let service = self.worktrees.as_ref().ok_or_else(|| {
                talos_error::TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    "Worker worktree operations are unavailable.",
                )
            })?;
            Ok(service.execute(context.user_id, request))
        })
    }
    pub fn project_status(
        &self,
        context: WorkerEnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, TalosResult<ProjectStatus>> {
        Box::pin(async move {
            crate::manager::actor(&context)?;
            Ok(self.fs().project_status_for_directory(&directory))
        })
    }
    pub fn validate_project_directory(
        &self,
        context: WorkerEnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, TalosResult<PathBuf>> {
        Box::pin(async move {
            crate::manager::actor(&context)?;
            validate_project_directory(&directory)?;
            let directory = talos_fs::canonicalize_path(&directory)?;
            talos_fs::read_directory(&directory)?;
            Ok(directory)
        })
    }
}
