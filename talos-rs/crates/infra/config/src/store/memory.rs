use super::{
    model_readiness_for_llm, AgentProviderDefaults, AgentProviderKind, BrowserPreferencesConfig,
    ConfigStore, GitConfig, LlmConfig, LlmConfigRead, SessionMessageSendPolicy,
    WebSearchToolConfig, WorktreeConfig,
};
use std::collections::BTreeMap;
use talos_error::TalosResult;

pub struct InMemoryLlmConfigStore {
    llm: std::sync::RwLock<LlmConfig>,
    web_search: std::sync::RwLock<WebSearchToolConfig>,
    agent_providers: std::sync::RwLock<BTreeMap<AgentProviderKind, AgentProviderDefaults>>,
    session_message_send_policy: std::sync::RwLock<SessionMessageSendPolicy>,
    browser: std::sync::RwLock<BrowserPreferencesConfig>,
    git: std::sync::RwLock<GitConfig>,
    worktree: std::sync::RwLock<WorktreeConfig>,
}

impl InMemoryLlmConfigStore {
    pub fn new(llm: LlmConfig) -> Self {
        Self {
            llm: std::sync::RwLock::new(llm),
            web_search: std::sync::RwLock::new(WebSearchToolConfig::default()),
            agent_providers: std::sync::RwLock::default(),
            session_message_send_policy: std::sync::RwLock::default(),
            browser: std::sync::RwLock::default(),
            git: std::sync::RwLock::default(),
            worktree: std::sync::RwLock::default(),
        }
    }
}

impl ConfigStore for InMemoryLlmConfigStore {
    fn load_llm_raw(&self) -> TalosResult<LlmConfig> {
        Ok(self.llm.read().expect("llm config read lock").clone())
    }

    fn load_llm_read(&self) -> TalosResult<LlmConfigRead> {
        let llm = self.load_llm_raw()?;
        Ok(LlmConfigRead {
            model_readiness: model_readiness_for_llm(&llm),
            config: llm,
            provider_keys: BTreeMap::new(),
        })
    }

    fn save_llm(&self, llm: &LlmConfig) -> TalosResult<LlmConfig> {
        *self.llm.write().expect("llm config write lock") = llm.clone();
        Ok(llm.clone())
    }

    fn load_web_search_read(&self) -> TalosResult<WebSearchToolConfig> {
        Ok(self
            .web_search
            .read()
            .expect("web search config read lock")
            .clone())
    }

    fn save_web_search(
        &self,
        web_search: &WebSearchToolConfig,
    ) -> TalosResult<WebSearchToolConfig> {
        *self
            .web_search
            .write()
            .expect("web search config write lock") = web_search.clone();
        Ok(web_search.clone())
    }

    fn load_agent_providers(
        &self,
    ) -> TalosResult<BTreeMap<AgentProviderKind, AgentProviderDefaults>> {
        Ok(self
            .agent_providers
            .read()
            .expect("agent providers read lock")
            .clone())
    }

    fn save_agent_provider(
        &self,
        kind: AgentProviderKind,
        defaults: Option<&AgentProviderDefaults>,
    ) -> TalosResult<()> {
        let mut providers = self
            .agent_providers
            .write()
            .expect("agent providers write lock");
        if let Some(defaults) = defaults {
            defaults.validate()?;
            providers.insert(kind, defaults.clone());
        } else {
            providers.remove(&kind);
        }
        Ok(())
    }

    fn load_session_message_send_policy(&self) -> TalosResult<SessionMessageSendPolicy> {
        Ok(*self
            .session_message_send_policy
            .read()
            .expect("send policy read lock"))
    }

    fn save_session_message_send_policy(
        &self,
        policy: SessionMessageSendPolicy,
    ) -> TalosResult<()> {
        *self
            .session_message_send_policy
            .write()
            .expect("send policy write lock") = policy;
        Ok(())
    }

    fn load_browser_preferences(&self) -> TalosResult<BrowserPreferencesConfig> {
        Ok(self
            .browser
            .read()
            .expect("browser config read lock")
            .clone())
    }

    fn save_browser_preferences(
        &self,
        config: &BrowserPreferencesConfig,
    ) -> TalosResult<BrowserPreferencesConfig> {
        *self.browser.write().expect("browser config write lock") = config.clone();
        Ok(config.clone())
    }

    fn load_git_config(&self) -> TalosResult<GitConfig> {
        Ok(self.git.read().expect("git config read lock").clone())
    }

    fn save_git_config(&self, config: &GitConfig) -> TalosResult<GitConfig> {
        config.validate()?;
        *self.git.write().expect("git config write lock") = config.clone();
        Ok(config.clone())
    }

    fn load_worktree_config(&self) -> TalosResult<WorktreeConfig> {
        Ok(self
            .worktree
            .read()
            .expect("worktree config read lock")
            .clone())
    }

    fn save_worktree_config(&self, config: &WorktreeConfig) -> TalosResult<WorktreeConfig> {
        let normalized = config.normalized();
        normalized.validate()?;
        *self.worktree.write().expect("worktree config write lock") = normalized.clone();
        Ok(normalized)
    }
}
