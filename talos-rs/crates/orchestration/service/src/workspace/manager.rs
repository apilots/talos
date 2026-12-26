//! Local workspace, memory, skill and filesystem management.
use super::{environment_actor, fs::FsService};
use agent_protocol::{AgentFuture, EnvironmentContext};
use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
};
use talos_config::Config;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::*;

pub struct Workspace {
    worktrees: Option<Arc<super::WorktreeService>>,
    config: Arc<RwLock<Config>>,
    preview_roots: super::fs::preview::PreviewRoots,
    home: Option<PathBuf>,
    workspace_memory: Arc<super::UserWorkspaceMemoryService>,
    memory_service: Option<super::MemoryService>,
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
        }
    }
    pub(crate) fn memory(
        &self,
        context: &EnvironmentContext,
    ) -> TalosResult<(talos_auth::Actor, crate::workspace::MemoryService)> {
        let service = self.memory_service.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Memory service is unavailable",
            )
        })?;
        let (actor, config) = self.workspace_config(context)?;
        Ok((actor, service.with_config(config)?))
    }
    pub(crate) fn set_worktrees(&mut self, worktrees: Arc<super::WorktreeService>) {
        self.worktrees = Some(worktrees);
    }

    pub(crate) fn set_memory_service(&mut self, memory: super::MemoryService) {
        self.memory_service = Some(memory);
    }

    pub(crate) fn set_workspace_memory(&mut self, memory: Arc<super::UserWorkspaceMemoryService>) {
        self.workspace_memory = memory;
    }

    fn workspace_config(
        &self,
        context: &EnvironmentContext,
    ) -> TalosResult<(talos_auth::Actor, Config)> {
        let actor = environment_actor(context)?;
        let mut config = self.snapshot();
        if let Some(id) = &context.workspace_id {
            config.resolve_workspace(id, &context.user_id)?;
            config.workspaces.default_workspace_id = id.clone();
        }
        Ok((actor, config))
    }
    pub fn docs(
        &self,
        context: &EnvironmentContext,
    ) -> TalosResult<crate::workspace::WorkspaceDocService> {
        let (_, config) = self.workspace_config(context)?;
        Ok(crate::workspace::WorkspaceDocService::new(config)
            .with_user_workspace_memory(self.workspace_memory.clone()))
    }
    pub(crate) fn snapshot(&self) -> Config {
        self.config
            .read()
            .expect("Execution config lock poisoned")
            .clone()
    }
    fn fs(&self) -> FsService {
        FsService::new(self.snapshot().fs.directory_picker, self.home.clone())
    }

    pub fn workspace_info(
        &self,
        context: EnvironmentContext,
    ) -> AgentFuture<'_, TalosResult<WorkspaceInfoResponse>> {
        Box::pin(async move {
            environment_actor(&context)?;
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
        context: EnvironmentContext,
        params: PreviewResourceRequest,
    ) -> AgentFuture<'_, TalosResult<PreviewResourceResponse>> {
        Box::pin(async move {
            environment_actor(&context)?;
            self.preview_roots.operate(context.user_id, params).await
        })
    }
    pub fn read_directory(
        &self,
        context: EnvironmentContext,
        params: FsDirectoryReadRequest,
    ) -> AgentFuture<'_, TalosResult<FsDirectorySnapshot>> {
        Box::pin(async move {
            self.fs()
                .read_directory(&environment_actor(&context)?, params.path)
                .await
        })
    }
    pub fn create_directory(
        &self,
        context: EnvironmentContext,
        params: FsDirectoryCreateRequest,
    ) -> AgentFuture<'_, TalosResult<FsDirectoryCreateResponse>> {
        Box::pin(async move {
            self.fs()
                .create_directory(&environment_actor(&context)?, params.parent, params.name)
                .await
        })
    }
    pub fn git_checkout(
        &self,
        context: EnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, TalosResult<GitCheckoutResponse>> {
        Box::pin(async move {
            environment_actor(&context)?;
            crate::workspace::worktree::inspect(&directory).await
        })
    }
    pub fn worktree(
        &self,
        context: EnvironmentContext,
        request: talos_types::WorktreeRequest,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::WorktreeUpdateStream>> {
        Box::pin(async move {
            environment_actor(&context)?;
            let service = self.worktrees.as_ref().ok_or_else(|| {
                talos_error::TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    "Worktree operations are unavailable.",
                )
            })?;
            Ok(service.execute(context.user_id, request))
        })
    }
    pub fn project_status(
        &self,
        context: EnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, TalosResult<ProjectStatus>> {
        Box::pin(async move {
            environment_actor(&context)?;
            Ok(self.fs().project_status_for_directory(&directory))
        })
    }
    pub fn validate_project_directory(
        &self,
        context: EnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, TalosResult<PathBuf>> {
        Box::pin(async move {
            environment_actor(&context)?;
            validate_project_directory(&directory)?;
            let directory = talos_fs::canonicalize_path(&directory)?;
            talos_fs::read_directory(&directory)?;
            Ok(directory)
        })
    }
}
