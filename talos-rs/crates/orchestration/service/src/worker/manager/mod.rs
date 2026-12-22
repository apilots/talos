//! Reusable environment implementation assembled and owned by TalosWorker.
use talos_auth::Actor;
pub mod files;
pub mod plugins;
use agent_protocol::WorkerEnvironmentContext;
use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
};
use talos_config::Config;
use talos_error::{ErrorCode, TalosError, TalosResult};

pub(crate) mod definitions;
mod environment;
mod history;

pub struct Manager {
    uploads: environment::Uploads,
    files: Option<Arc<files::FileService>>,
    session_owner: Option<talos_run_control::SessionOwner>,
    store: Option<Arc<talos_store::WorkerExecutionStore>>,
    definitions: Option<crate::worker::manager::definitions::AgentDefinitions>,
    workspace: crate::worker::workspace::Workspace,
    config: Arc<RwLock<Config>>,
    plugins: Option<plugins::PluginManagerService>,
    config_service: Option<crate::worker::config::ConfigService>,
    browser: Option<Arc<talos_browser::BrowserRuntime>>,
}

impl Manager {
    #[must_use]
    pub fn with_files(mut self, files: Option<Arc<files::FileService>>) -> Self {
        self.files = files;
        self
    }

    pub fn files(&self) -> TalosResult<&Arc<files::FileService>> {
        self.files.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker files are unavailable.",
            )
        })
    }

    /// The Worker passes its live configuration and host home at composition.
    pub fn new(config: Arc<RwLock<Config>>, home: Option<PathBuf>) -> Self {
        Self {
            files: None,
            uploads: Default::default(),
            session_owner: None,
            store: None,
            definitions: None,
            workspace: crate::worker::workspace::Workspace::new(config.clone(), home),
            config,
            plugins: None,
            config_service: None,
            browser: None,
        }
    }
    pub(crate) fn with_session_owner(
        mut self,
        owner: Option<talos_run_control::SessionOwner>,
    ) -> Self {
        self.session_owner = owner;
        self
    }

    #[must_use]
    pub fn with_execution_history(
        mut self,
        history: Arc<talos_store::WorkerExecutionStore>,
    ) -> Self {
        self.store = Some(history);
        self
    }

    #[must_use]
    pub(crate) fn with_agent_definitions(
        mut self,
        definitions: crate::worker::manager::definitions::AgentDefinitions,
    ) -> Self {
        self.definitions = Some(definitions);
        self
    }

    pub fn with_worktrees(
        mut self,
        worktrees: Arc<crate::worker::workspace::WorkerWorktreeService>,
    ) -> Self {
        self.workspace.set_worktrees(worktrees);
        self
    }
    #[must_use]
    pub(crate) fn with_user_workspace_memory(
        mut self,
        memory: Arc<crate::worker::workspace::UserWorkspaceMemoryService>,
    ) -> Self {
        self.workspace.set_workspace_memory(memory);
        self
    }
    #[must_use]
    pub fn with_memory_service(mut self, memory: crate::worker::workspace::MemoryService) -> Self {
        self.workspace.set_memory_service(memory);
        self
    }
    #[must_use]
    pub fn with_plugin_manager(mut self, plugins: plugins::PluginManagerService) -> Self {
        self.plugins = Some(plugins);
        self
    }
    pub fn with_config_service(mut self, service: crate::worker::config::ConfigService) -> Self {
        self.config_service = Some(service);
        self
    }

    pub(crate) fn with_browser(mut self, browser: Arc<talos_browser::BrowserRuntime>) -> Self {
        self.browser = Some(browser);
        self
    }

    pub fn agents(&self) -> TalosResult<&crate::worker::agent::AgentDefinitions> {
        self.definitions.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker Agent management is unavailable.",
            )
        })
    }

    pub fn config(&self) -> TalosResult<&crate::worker::config::ConfigService> {
        self.config_service.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker configuration service is unavailable",
            )
        })
    }

    fn skills(
        &self,
        context: &WorkerEnvironmentContext,
    ) -> TalosResult<crate::worker::workspace::SkillsService> {
        actor(context)?;
        Ok(crate::worker::workspace::SkillsService::new(
            self.snapshot().agent.kernel.skills,
            self.plugins()?.clone(),
        ))
    }

    fn workspace_docs(
        &self,
        context: &WorkerEnvironmentContext,
        agent_id: Option<&str>,
    ) -> TalosResult<crate::worker::workspace::WorkspaceDocService> {
        let service = self.workspace.docs(context)?;
        match agent_id {
            Some(id) => Ok(service.with_workspace(self.agents()?.workspace(context, id)?)),
            None => Ok(service),
        }
    }

    /// Starts authorization only for this Worker's configured callback authority.
    pub async fn start_mcp_authentication(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::McpAuthenticationStartParams,
    ) -> TalosResult<talos_types::McpAuthenticationStartResponse> {
        actor(&context)?;
        if let agent_protocol::McpOAuthCallbackTarget::ControlPlaneRelay { uri } =
            &params.callback_target
        {
            if uri != &talos_mcp::mcp_relay_callback_uri(&self.snapshot().cloud.agent_base_url)? {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "MCP callback origin is not the configured control plane.",
                ));
            }
        }
        self.plugins()?
            .start_mcp_authentication_with_callback(params, Some(context.user_id))
            .await
    }

    pub fn plugins(&self) -> TalosResult<&plugins::PluginManagerService> {
        self.plugins.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker plugin management is unavailable",
            )
        })
    }
    fn snapshot(&self) -> Config {
        self.config
            .read()
            .expect("Worker config lock poisoned")
            .clone()
    }
}

pub(crate) fn actor(context: &WorkerEnvironmentContext) -> TalosResult<Actor> {
    if context.user_id.trim().is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Worker actor cannot be empty",
        ));
    }
    Ok(Actor::regular(&context.user_id).with_username(context.username.clone()))
}
