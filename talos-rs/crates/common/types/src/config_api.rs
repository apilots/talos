use std::collections::BTreeMap;

use crate::{AgentProviderKind, ModelRef, ReasoningEffort, UserPermissionMode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use talos_config::{
    BrowserLinkOpenDestination, BrowserPreferencesConfig, GitConfig, GitPrMergeMethod, LlmConfig,
    ModelReadiness, ProviderKeyStatus, ProviderProtocolCapabilities, SessionMessageSendPolicy,
    WebSearchProviderConfig, WebSearchProviderRuntimeConfig, WebSearchToolConfig, WorktreeConfig,
};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum ConfigPath {
    #[default]
    Llm,
    WebSearch,
    SessionMessageSendPolicy,
    AgentProviders,
    Browser,
    Git,
    Worktree,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct ConfigGetRequest {
    #[ts(optional = nullable)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub path: ConfigPath,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct ConfigUpdateRequest {
    #[ts(optional = nullable)]
    pub node_id: Option<String>,
    pub value: ConfigValue,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct ConfigDeleteRequest {
    #[ts(optional = nullable)]
    pub node_id: Option<String>,
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct ConfigDeleteResponse {
    pub success: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct ConfigReloadRequest {
    #[ts(optional = nullable)]
    pub node_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct ConfigReloadResponse {
    pub success: bool,
}

// The public API uses product permissions. Keep YAML spellings and launch options private.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentProviderDefaults {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<ModelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub permission_mode: Option<UserPermissionMode>,
}

impl AgentProviderDefaults {
    pub fn validate(&self, catalog: &crate::ModelListResponse) -> crate::TalosResult<()> {
        let invalid =
            |message| crate::TalosError::new(talos_error::ErrorCode::InvalidRequest, message);
        if self
            .permission_mode
            .is_some_and(|mode| !catalog.permission_modes.contains(&mode))
        {
            return Err(invalid("Unsupported Agent permission mode"));
        }
        if let Some(model) = &self.model {
            let info = catalog
                .models
                .iter()
                .find(|entry| entry.provider == model.provider && entry.model.id == model.id)
                .ok_or_else(|| invalid("Model unavailable for this Agent Provider"))?;
            if self.reasoning_effort.is_none()
                && info.reasoning_reset == Some(crate::ReasoningReset::Required)
            {
                return Err(invalid("This model requires a reasoning effort"));
            }
            info.model
                .validate_reasoning_effort(self.reasoning_effort)?;
        }
        Ok(())
    }
}

impl From<talos_config::AgentProviderDefaults> for AgentProviderDefaults {
    fn from(value: talos_config::AgentProviderDefaults) -> Self {
        Self {
            model: value.model,
            reasoning_effort: value.reasoning_effort,
            permission_mode: value.permission_mode.as_ref().map(Into::into),
        }
    }
}

impl From<AgentProviderDefaults> for talos_config::AgentProviderDefaults {
    fn from(value: AgentProviderDefaults) -> Self {
        use talos_config::ToolUserPermissionModeConfig as Mode;
        Self {
            model: value.model,
            reasoning_effort: value.reasoning_effort,
            permission_mode: value.permission_mode.map(|mode| match mode {
                UserPermissionMode::AskForApproval => Mode::AskForApproval,
                UserPermissionMode::ApproveForMe => Mode::ApproveForMe,
                UserPermissionMode::FullAccess => Mode::FullAccess,
            }),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum ConfigValue {
    Llm(Box<LlmConfig>),
    WebSearch(Box<WebSearchToolConfig>),
    SessionMessageSendPolicy(SessionMessageSendPolicy),
    AgentProviders {
        #[serde(rename = "providerKind")]
        #[ts(rename = "providerKind")]
        provider_kind: AgentProviderKind,
        defaults: Option<AgentProviderDefaults>,
    },
    Browser(BrowserPreferencesConfig),
    Git(GitConfig),
    Worktree(WorktreeConfig),
}

impl ConfigValue {
    /// Whether applying this update replaces live execution runtime components.
    pub fn requires_runtime_reload(&self) -> bool {
        match self {
            Self::Llm(_) | Self::WebSearch(_) | Self::AgentProviders { .. } => true,
            Self::SessionMessageSendPolicy(_)
            | Self::Browser(_)
            | Self::Git(_)
            | Self::Worktree(_) => false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum ConfigResponse {
    Llm {
        config: Box<LlmConfig>,
        model_readiness: ModelReadiness,
        provider_keys: BTreeMap<String, ProviderKeyStatus>,
        provider_capabilities: BTreeMap<String, ProviderProtocolCapabilities>,
    },
    WebSearch {
        config: Box<WebSearchToolConfig>,
    },
    AgentProviders {
        config: BTreeMap<AgentProviderKind, AgentProviderDefaults>,
    },
    SessionMessageSendPolicy {
        policy: SessionMessageSendPolicy,
    },
    Browser {
        config: BrowserPreferencesConfig,
    },
    Git {
        config: GitConfig,
    },
    Worktree {
        config: WorktreeConfig,
    },
}

impl From<talos_config::LlmConfigRead> for ConfigResponse {
    fn from(value: talos_config::LlmConfigRead) -> Self {
        let provider_capabilities = value.config.protocol_capabilities();
        Self::Llm {
            config: Box::new(value.config),
            model_readiness: value.model_readiness,
            provider_keys: value.provider_keys,
            provider_capabilities,
        }
    }
}

impl From<WebSearchToolConfig> for ConfigResponse {
    fn from(config: WebSearchToolConfig) -> Self {
        Self::WebSearch {
            config: Box::new(config),
        }
    }
}
