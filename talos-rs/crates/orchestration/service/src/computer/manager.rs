//! Reusable computer environment implementation used by runtime assembly.
use crate::file as files;
use crate::plugins;
use crate::workspace::environment_actor as actor;
use agent_protocol::EnvironmentContext;
use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
};
use talos_config::Config;
use talos_error::{ErrorCode, TalosError, TalosResult};

pub struct Manager {
    pub(super) files: Option<Arc<files::FileService>>,
    pub(super) session_owner: Option<talos_run_control::SessionOwner>,
    pub(super) store: Option<Arc<talos_store::SqliteExecutionStore>>,
    pub(super) definitions: Option<crate::agents::definitions::AgentDefinitions>,
    pub(super) workspace: crate::workspace::Workspace,
    pub(super) plugins: Option<plugins::PluginManagerService>,
    pub(super) config_service: Option<crate::config::ConfigService>,
    pub(super) browser: Option<Arc<talos_browser::BrowserRuntime>>,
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
                "Execution files are unavailable.",
            )
        })
    }

    /// The runtime passes its live configuration and host home at composition.
    pub fn new(config: Arc<RwLock<Config>>, home: Option<PathBuf>) -> Self {
        Self {
            files: None,
            session_owner: None,
            store: None,
            definitions: None,
            workspace: crate::workspace::Workspace::new(config, home),
            plugins: None,
            config_service: None,
            browser: None,
        }
    }
    pub fn with_session_owner(mut self, owner: Option<talos_run_control::SessionOwner>) -> Self {
        self.session_owner = owner;
        self
    }

    #[must_use]
    pub fn with_execution_history(
        mut self,
        history: Arc<talos_store::SqliteExecutionStore>,
    ) -> Self {
        self.store = Some(history);
        self
    }

    #[must_use]
    pub fn with_agent_definitions(mut self, definitions: crate::agents::AgentDefinitions) -> Self {
        self.definitions = Some(definitions);
        self
    }

    pub fn with_worktrees(mut self, worktrees: Arc<crate::workspace::WorktreeService>) -> Self {
        self.workspace.set_worktrees(worktrees);
        self
    }
    #[must_use]
    pub fn with_user_workspace_memory(
        mut self,
        memory: Arc<crate::workspace::UserWorkspaceMemoryService>,
    ) -> Self {
        self.workspace.set_workspace_memory(memory);
        self
    }
    #[must_use]
    pub fn with_memory_service(mut self, memory: crate::workspace::MemoryService) -> Self {
        self.workspace.set_memory_service(memory);
        self
    }
    #[must_use]
    pub fn with_plugin_manager(mut self, plugins: plugins::PluginManagerService) -> Self {
        self.plugins = Some(plugins);
        self
    }
    pub fn with_config_service(mut self, service: crate::config::ConfigService) -> Self {
        self.config_service = Some(service);
        self
    }

    pub fn with_browser(mut self, browser: Arc<talos_browser::BrowserRuntime>) -> Self {
        self.browser = Some(browser);
        self
    }

    pub fn agents(&self) -> TalosResult<&crate::agents::definitions::AgentDefinitions> {
        self.definitions.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Execution Agent management is unavailable.",
            )
        })
    }

    pub fn config(&self) -> TalosResult<&crate::config::ConfigService> {
        self.config_service.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Execution configuration service is unavailable",
            )
        })
    }

    pub(super) fn skills(
        &self,
        context: &EnvironmentContext,
    ) -> TalosResult<crate::workspace::SkillsService> {
        actor(context)?;
        Ok(crate::workspace::SkillsService::new(
            self.workspace.snapshot().agent.kernel.skills,
            Arc::new(self.plugins()?.clone()),
        ))
    }

    pub(super) fn workspace_docs(
        &self,
        context: &EnvironmentContext,
        agent_id: Option<&str>,
    ) -> TalosResult<crate::workspace::WorkspaceDocService> {
        let service = self.workspace.docs(context)?;
        match agent_id {
            Some(id) => Ok(service.with_workspace(self.agents()?.workspace(
                context,
                &talos_agent::ProviderInstanceKey::Agent(id.to_owned()),
            )?)),
            None => Ok(service),
        }
    }

    pub fn plugins(&self) -> TalosResult<&plugins::PluginManagerService> {
        self.plugins.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Execution plugin management is unavailable",
            )
        })
    }
}
