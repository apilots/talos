use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use talos_config::{
    is_managed_request_parameter, CustomProviderConfig, LlmConfig, LlmProtocol, ModelCostConfig,
    ModelInputKind, ModelRef, ModelSelectionCapabilities, ModelSpeed, ProviderConfig,
    ProviderHttpTimeouts, ProviderModelConfig, ReasoningControl, ReasoningEffort, ReasoningReplay,
};

pub type TalosConfig = talos_config::Config;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentProviderAccountStatusRequest {
    pub node_id: String,
    pub provider_kind: crate::AgentProviderKind,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub refresh: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct AgentProviderAccountStatusResponse {
    pub accounts: Vec<AgentProviderAccount>,
    /// Observation time in Unix seconds.
    pub refreshed_at: i64,
}

/// Optional client intent hint for server-controlled new-chat prewarming.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum ModelPrewarmIntent {
    /// User selected this provider in a new Standard chat draft.
    Draft,
    /// User left the new Standard chat draft without sending.
    Leave,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct ModelListRequest {
    /// Omitted or null preserves the existing target selection.
    #[serde(default)]
    #[ts(optional)]
    pub node_id: Option<String>,
    /// Provider to inspect; mutually exclusive with `agent_id`. Omitted defaults to the Kernel Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub provider_kind: Option<crate::AgentProviderKind>,
    /// Bound Agent to inspect; mutually exclusive with `provider_kind`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub agent_id: Option<String>,
    /// Force a fresh Provider probe and rewrite the persisted observation snapshot.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub refresh: bool,
    /// Optional new-chat draft selection/leave hint for server-controlled prewarming.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub prewarm: Option<ModelPrewarmIntent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentProviderAccount {
    /// Public service name, never a user identifier.
    pub label: Option<String>,
    pub status: crate::AgentAccountStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelListResponse {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<crate::UserPermissionMode>>", optional)]
    pub permission_modes: Vec<crate::UserPermissionMode>,
    /// The default when the Session has no explicit permission override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_permission_mode: Option<crate::UserPermissionMode>,
    /// Negotiated operations for an Agent-owned Session, independent of model choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent_capabilities: Option<AgentSessionCapabilities>,
    /// Input kinds advertised by a Provider that manages its own model catalog.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ModelInputKind>>", optional)]
    pub agent_input: Vec<ModelInputKind>,
    pub models: Vec<ModelInfo>,
    pub default_model_selection: ModelSelection,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<AgentConfigOption>>", optional)]
    pub agent_options: Vec<AgentConfigOption>,
    /// Legacy field. New clients read agentProvider/accountStatus independently.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<AgentProviderAccount>>", optional)]
    pub accounts: Vec<AgentProviderAccount>,
    /// Epoch milliseconds when this Provider observation snapshot was last refreshed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub refreshed_at: Option<i64>,
}

impl ModelListResponse {
    pub fn resolve_catalog_selection(
        provider_kind: crate::AgentProviderKind,
        catalog: Self,
        selection: &ModelSelection,
    ) -> crate::TalosResult<Option<ModelInfo>> {
        // Native runtime options are ultimately applied and validated by the Provider.
        let default = &catalog.default_model_selection;
        if default.agent_options.is_some() {
            if selection.agent_options.is_none()
                || selection.model_ref.provider != default.model_ref.provider
            {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Model selection does not belong to the bound Agent Provider",
                ));
            }
            if provider_kind != crate::AgentProviderKind::Kernel {
                let invalid = |message| {
                    talos_error::TalosError::new(talos_error::ErrorCode::InvalidRequest, message)
                };
                if catalog.models.is_empty() {
                    if selection.model_ref != default.model_ref
                        || selection.reasoning_effort != default.reasoning_effort
                    {
                        return Err(invalid(
                            "Agent Provider only exposes its default model selection",
                        ));
                    }
                } else {
                    let model = catalog
                        .models
                        .iter()
                        .find(|model| {
                            model.provider == selection.model_ref.provider
                                && model.model.id == selection.model_ref.id
                        })
                        .ok_or_else(|| invalid("Model unavailable for this Agent Provider"))?;
                    if selection.reasoning_effort.is_none()
                        && model.reasoning_reset == Some(ReasoningReset::Required)
                        && !catalog.agent_options.iter().any(|option| {
                            option.category.as_deref() == Some("thought_level")
                                && matches!(
                                    selection.agent_options.as_ref().and_then(|values| values.get(&option.id)),
                                    Some(AgentConfigValue::Id(value))
                                        if option.choices.iter().any(|choice| choice.value == *value)
                                )
                        })
                    {
                        return Err(invalid("This model requires a reasoning effort"));
                    }
                    model
                        .model
                        .validate_reasoning_effort(selection.reasoning_effort)?;
                }
            }
            return Ok(None);
        }
        selection.resolve_in_catalog(catalog.models).map(Some)
    }

    pub fn configured(
        config: &TalosConfig,
        bound_permission_mode: Option<crate::UserPermissionMode>,
    ) -> crate::TalosResult<Self> {
        let defaults = config
            .agent
            .providers
            .get(&crate::AgentProviderKind::Kernel);
        let default_model_selection =
            match defaults.and_then(ModelSelection::from_provider_defaults) {
                Some(selection) => selection,
                None => resolve_default_model_selection(&config.llm)?,
            };
        let default_permission_mode = bound_permission_mode.unwrap_or_else(|| {
            config
                .agent
                .default_kernel_permission_mode(&config.agent.kernel)
                .into()
        });
        Ok(Self {
            permission_modes: crate::UserPermissionMode::ALL.to_vec(),
            default_permission_mode: Some(default_permission_mode),
            agent_capabilities: None,
            agent_input: Vec::new(),
            agent_options: Vec::new(),
            accounts: Vec::new(),
            refreshed_at: None,
            models: resolve_model_catalog(&config.llm),
            default_model_selection,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionCapabilities {
    pub dynamic_input: bool,
    pub background_work: bool,
    pub native_history: bool,
    pub account_status: bool,
}

/// Opaque identifiers and booleans are distinct, including identifiers like "false".
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(untagged)]
pub enum AgentConfigValue {
    Id(String),
    Boolean(bool),
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfigChoice {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
    pub group_id: Option<String>,
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub permission_mode: Option<crate::UserPermissionMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfigOption {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub current: AgentConfigValue,
    pub choices: Vec<AgentConfigChoice>,
}

/// Selects a model and the reasoning policy applied to requests using it.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelSelection {
    pub model_ref: ModelRef,
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Present only for Provider-managed choices. An empty model ID delegates
    /// selection to the Provider when it has not advertised a model selector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent_options: Option<std::collections::BTreeMap<String, AgentConfigValue>>,
}

impl ModelSelection {
    pub fn new(model_ref: ModelRef, reasoning_effort: Option<ReasoningEffort>) -> Self {
        Self {
            agent_options: None,
            model_ref,
            reasoning_effort,
        }
    }

    pub fn from_provider_defaults(defaults: &talos_config::AgentProviderDefaults) -> Option<Self> {
        Some(Self::new(
            defaults.model.clone()?,
            defaults.reasoning_effort,
        ))
    }

    pub fn without_reasoning(model_ref: ModelRef) -> Self {
        Self::new(model_ref, None)
    }

    /// Creates the explicit default selection declared by configured model metadata.
    pub fn from_model(model_ref: ModelRef, model: &ProviderModelConfig) -> Self {
        let capabilities = model.selection_capabilities();
        Self {
            agent_options: None,
            model_ref,
            reasoning_effort: capabilities.default_reasoning_effort,
        }
    }

    /// Apply the same selection checks at settings validation and execution admission.
    pub fn resolve_in_catalog(&self, catalog: Vec<ModelInfo>) -> crate::TalosResult<ModelInfo> {
        let model = catalog
            .into_iter()
            .find(|model| {
                model.provider == self.model_ref.provider && model.model.id == self.model_ref.id
            })
            .ok_or_else(|| {
                crate::TalosError::localized(talos_error::ErrorLocalization::ModelNotConfigured {
                    provider: self.model_ref.provider.clone(),
                    model: self.model_ref.id.clone(),
                })
            })?;
        self.resolve_reasoning(&model)?;
        Ok(model)
    }

    /// Resolves the product-level selection against the selected model's capabilities.
    pub fn resolve_reasoning(
        &self,
        model: &ModelInfo,
    ) -> crate::TalosResult<Option<ReasoningEffort>> {
        if self.agent_options.is_some()
            || self.model_ref.provider != model.provider
            || self.model_ref.id != model.model.id
        {
            return Err(crate::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!(
                    "model selection '{}:{}' does not match model metadata '{}:{}'",
                    self.model_ref.provider, self.model_ref.id, model.provider, model.model.id
                ),
            ));
        }

        model
            .model
            .validate_reasoning_effort(self.reasoning_effort)?;
        Ok(self.reasoning_effort)
    }
}

/// Meaning of an omitted reasoning effort for a model with graded reasoning.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ReasoningReset {
    Off,
    Inherit,
    Required,
}

/// Adds provider identity to canonical configured model metadata.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
pub struct ModelInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reasoning_reset: Option<ReasoningReset>,
    pub provider: String,
    /// Display label only; routing continues to use provider.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub provider_name: Option<String>,
    /// Configuration-derived controls for clients; never a second capability store.
    #[serde(default)]
    pub selection_capabilities: ModelSelectionCapabilities,
    #[serde(flatten)]
    pub model: ProviderModelConfig,
}

impl ModelInfo {
    pub fn from_provider_model(provider: impl Into<String>, model: ProviderModelConfig) -> Self {
        Self {
            provider: provider.into(),
            provider_name: None,
            reasoning_reset: None,
            selection_capabilities: model.selection_capabilities(),
            model,
        }
    }
}

/// Builds the configured model catalog in stable provider and configuration order.
pub fn resolve_model_catalog(llm: &LlmConfig) -> Vec<ModelInfo> {
    llm.providers()
        .into_iter()
        .flat_map(|(provider, config)| {
            config
                .models
                .iter()
                .filter(|model| !model.id.trim().is_empty())
                .cloned()
                .map(move |model| {
                    let mut info = ModelInfo::from_provider_model(provider, model);
                    info.provider_name = llm
                        .custom_providers
                        .get(provider)
                        .map(|entry| entry.name.clone());
                    info
                })
        })
        .collect()
}

/// Resolves the configured default model into a complete persisted selection.
pub fn resolve_default_model_selection(llm: &LlmConfig) -> crate::TalosResult<ModelSelection> {
    let model_ref = ModelRef {
        provider: llm.provider.clone(),
        id: llm.model.clone(),
    };
    let model = resolve_model_catalog(llm)
        .into_iter()
        .find(|model| model.provider == model_ref.provider && model.model.id == model_ref.id)
        .ok_or_else(|| {
            // The existing wire descriptor requires non-empty display parameters.
            let label = |id: &str| {
                if id.trim().is_empty() {
                    "—".to_owned()
                } else {
                    id.to_owned()
                }
            };
            crate::TalosError::localized(talos_error::ErrorLocalization::ModelNotConfigured {
                provider: label(&model_ref.provider),
                model: label(&model_ref.id),
            })
        })?;
    Ok(ModelSelection::from_model(model_ref, &model.model))
}

/// Resolves the configured Inner Model or the Agent default against the shared model catalog.
///
/// The explicit selection always wins. Provider and model identifiers are normalized only by
/// trimming whitespace; unknown pairs fail without falling back to another model.
pub fn resolve_inner_model_ref(
    configured_model: Option<&ModelRef>,
    agent_default_model: &ModelRef,
    model_catalog: &[ModelInfo],
) -> talos_error::TalosResult<ModelRef> {
    let selected = configured_model.unwrap_or(agent_default_model);
    let resolved = ModelRef {
        provider: selected.provider.trim().to_string(),
        id: selected.id.trim().to_string(),
    };
    if model_catalog
        .iter()
        .any(|entry| entry.provider == resolved.provider && entry.model.id == resolved.id)
    {
        return Ok(resolved);
    }
    Err(talos_error::TalosError::localized(
        talos_error::ErrorLocalization::ModelNotConfigured {
            provider: resolved.provider,
            model: resolved.id,
        },
    ))
}
