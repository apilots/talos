//! Read Computer-scoped YAML sections on demand without requiring a runtime reload.
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use talos_config::{
    AgentProviderDefaults, AgentProviderKind, BrowserPreferencesConfig, Config, ConfigStore,
    GitConfig, LlmConfig, LlmConfigRead, SessionMessageSendPolicy, WebSearchToolConfig,
    WorktreeConfig, YamlConfigStore,
};
use talos_error::TalosResult;

pub(crate) fn load_live_git_config(config: &Arc<RwLock<Config>>) -> TalosResult<GitConfig> {
    let (source_path, fallback) = {
        let guard = config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (guard.source_path(), guard.git.clone())
    };
    if source_path.exists() {
        YamlConfigStore::new(source_path).load_git_config()
    } else {
        Ok(fallback)
    }
}

pub(crate) struct LiveSectionConfigStore(pub(crate) Arc<RwLock<Config>>);

impl LiveSectionConfigStore {
    fn yaml_store(&self) -> YamlConfigStore {
        let guard = self
            .0
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        YamlConfigStore::with_env_path(guard.source_path(), guard.talos_paths().env_file)
    }
}

impl ConfigStore for LiveSectionConfigStore {
    fn load_llm_raw(&self) -> TalosResult<LlmConfig> {
        let (path, fallback) = {
            let guard = self
                .0
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (guard.source_path(), guard.llm.clone())
        };
        if path.exists() {
            self.yaml_store().load_llm_raw()
        } else {
            Ok(fallback)
        }
    }

    fn load_llm_read(&self) -> TalosResult<LlmConfigRead> {
        self.yaml_store().load_llm_read()
    }

    fn save_llm(&self, llm: &LlmConfig) -> TalosResult<LlmConfig> {
        self.yaml_store().save_llm(llm)
    }

    fn load_web_search_read(&self) -> TalosResult<WebSearchToolConfig> {
        self.yaml_store().load_web_search_read()
    }

    fn save_web_search(
        &self,
        web_search: &WebSearchToolConfig,
    ) -> TalosResult<WebSearchToolConfig> {
        self.yaml_store().save_web_search(web_search)
    }

    fn load_agent_providers(
        &self,
    ) -> TalosResult<BTreeMap<AgentProviderKind, AgentProviderDefaults>> {
        self.yaml_store().load_agent_providers()
    }

    fn save_agent_provider(
        &self,
        kind: AgentProviderKind,
        defaults: Option<&AgentProviderDefaults>,
    ) -> TalosResult<()> {
        self.yaml_store().save_agent_provider(kind, defaults)
    }

    fn load_session_message_send_policy(&self) -> TalosResult<SessionMessageSendPolicy> {
        self.yaml_store().load_session_message_send_policy()
    }

    fn save_session_message_send_policy(
        &self,
        policy: SessionMessageSendPolicy,
    ) -> TalosResult<()> {
        self.yaml_store().save_session_message_send_policy(policy)
    }

    fn load_browser_preferences(&self) -> TalosResult<BrowserPreferencesConfig> {
        let (path, fallback) = {
            let guard = self
                .0
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (guard.source_path(), guard.browser.clone())
        };
        if path.exists() {
            self.yaml_store().load_browser_preferences()
        } else {
            Ok(fallback)
        }
    }

    fn save_browser_preferences(
        &self,
        config: &BrowserPreferencesConfig,
    ) -> TalosResult<BrowserPreferencesConfig> {
        self.yaml_store().save_browser_preferences(config)
    }

    fn load_git_config(&self) -> TalosResult<GitConfig> {
        load_live_git_config(&self.0)
    }

    fn save_git_config(&self, config: &GitConfig) -> TalosResult<GitConfig> {
        self.yaml_store().save_git_config(config)
    }

    fn load_worktree_config(&self) -> TalosResult<WorktreeConfig> {
        let (path, fallback) = {
            let guard = self
                .0
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (guard.source_path(), guard.worktree.clone())
        };
        if path.exists() {
            self.yaml_store().load_worktree_config()
        } else {
            Ok(fallback)
        }
    }

    fn save_worktree_config(&self, config: &WorktreeConfig) -> TalosResult<WorktreeConfig> {
        self.yaml_store().save_worktree_config(config)
    }
}
