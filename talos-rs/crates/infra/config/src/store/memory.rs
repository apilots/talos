use super::{
    agent_definitions, model_readiness_for_llm, ConfigStore, LlmConfig, LlmConfigRead,
    SessionMessageSendPolicy, WebSearchToolConfig,
};
use std::collections::BTreeMap;
use talos_error::TalosResult;

pub struct InMemoryLlmConfigStore {
    agent_definitions: std::sync::RwLock<Vec<crate::AgentDefinitionConfig>>,
    llm: std::sync::RwLock<LlmConfig>,
    web_search: std::sync::RwLock<WebSearchToolConfig>,
    session_message_send_policy: std::sync::RwLock<SessionMessageSendPolicy>,
}

impl InMemoryLlmConfigStore {
    pub fn new(llm: LlmConfig) -> Self {
        Self {
            agent_definitions: Default::default(),
            llm: std::sync::RwLock::new(llm),
            web_search: std::sync::RwLock::new(WebSearchToolConfig::default()),
            session_message_send_policy: std::sync::RwLock::default(),
        }
    }
}

impl ConfigStore for InMemoryLlmConfigStore {
    fn load_agent_definitions_raw(&self) -> TalosResult<Vec<crate::AgentDefinitionConfig>> {
        Ok(self
            .agent_definitions
            .read()
            .expect("Agent definitions lock")
            .clone())
    }
    fn save_agent_definitions(
        &self,
        expected: &[crate::AgentDefinitionConfig],
        next: &[crate::AgentDefinitionConfig],
    ) -> TalosResult<()> {
        let mut definitions = self
            .agent_definitions
            .write()
            .expect("Agent definitions lock");
        agent_definitions::verify_snapshot(&definitions, expected)?;
        *definitions = next.to_vec();
        Ok(())
    }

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
}
