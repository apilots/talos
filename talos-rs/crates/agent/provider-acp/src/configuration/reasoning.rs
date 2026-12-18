//! Per-model `thought_level` isolation and bounded capability cache.

use std::sync::LazyLock;

use agent_client_protocol::v2::schema;
use moka::sync::Cache;
use sha2::{Digest, Sha256};
use talos_config::ReasoningEffort;
use talos_types::{AgentConfigChoice, AgentConfigOption, AgentConfigValue, ReasoningReset};

const THOUGHT_CACHE_CAPACITY: u64 = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ObservedThought {
    efforts: Vec<ReasoningEffort>,
    current: Option<ReasoningEffort>,
    reset: Option<ReasoningReset>,
}

static THOUGHT_CACHE: LazyLock<Cache<([u8; 32], String), ObservedThought>> = LazyLock::new(|| {
    Cache::builder()
        .max_capacity(THOUGHT_CACHE_CAPACITY)
        .build()
});

pub(super) fn reasoning(value: &str) -> Option<ReasoningEffort> {
    use ReasoningEffort::*;
    match value {
        "light" | "low" => Some(Light),
        "medium" => Some(Medium),
        "high" => Some(High),
        "xhigh" | "extra_high" => Some(XHigh),
        "max" => Some(Max),
        _ => None,
    }
}

pub(super) fn reset_choice(option: &AgentConfigOption) -> Option<&AgentConfigChoice> {
    option
        .choices
        .iter()
        .find(|c| matches!(c.value.as_str(), "off" | "none" | "default"))
}

fn active_model_id(options: &[AgentConfigOption]) -> Option<&str> {
    let mut models = options
        .iter()
        .filter(|o| o.category.as_deref() == Some("model"));
    let first = models.next()?;
    if models.next().is_some() {
        return None;
    }
    match &first.current {
        AgentConfigValue::Id(id) if !id.is_empty() => Some(id.as_str()),
        _ => None,
    }
}

fn extract_thought(options: &[AgentConfigOption]) -> ObservedThought {
    let thought = options
        .iter()
        .find(|o| o.category.as_deref() == Some("thought_level"));
    let efforts = thought
        .into_iter()
        .flat_map(|o| &o.choices)
        .filter_map(|c| reasoning(&c.value))
        .collect();
    let current = thought.and_then(|o| match &o.current {
        AgentConfigValue::Id(id) => reasoning(id),
        _ => None,
    });
    let reset = thought.map(|o| match reset_choice(o) {
        Some(choice) if choice.value == "default" => ReasoningReset::Inherit,
        Some(_) => ReasoningReset::Off,
        None => ReasoningReset::Required,
    });
    ObservedThought {
        efforts,
        current,
        reset,
    }
}

fn scope_hash(
    provider: &crate::ProviderInner,
    workspace: &talos_config::EffectiveWorkspace,
) -> Option<[u8; 32]> {
    serde_json::to_vec(&(
        &provider.state_root,
        &provider.provider_id,
        &provider.launch,
        &workspace.workspace_id,
        &workspace.user_id,
        &workspace.root,
    ))
    .ok()
    .map(|bytes| Sha256::digest(bytes).into())
}

fn record_observed_with_scope(scope: [u8; 32], options: &[AgentConfigOption]) {
    let Some(model_id) = active_model_id(options) else {
        return;
    };
    THOUGHT_CACHE.insert((scope, model_id.to_owned()), extract_thought(options));
}

pub(crate) fn record_native_options(
    provider: &crate::ProviderInner,
    workspace: &talos_config::EffectiveWorkspace,
    options: &[schema::SessionConfigOption],
) {
    let Some(scope) = scope_hash(provider, workspace) else {
        return;
    };
    if let Ok(projected) = super::project(options) {
        record_observed_with_scope(scope, &projected);
    }
}

pub(crate) fn models_for(
    provider: &crate::ProviderInner,
    workspace: &talos_config::EffectiveWorkspace,
    options: &[AgentConfigOption],
    input: &[talos_types::ModelInputKind],
) -> (Vec<talos_types::ModelInfo>, Option<ReasoningEffort>) {
    let scope = scope_hash(provider, workspace);
    if let Some(hash) = scope {
        record_observed_with_scope(hash, options);
    }
    let active_id = active_model_id(options);
    let active_thought = extract_thought(options);
    let choices = options
        .iter()
        .filter(|o| o.category.as_deref() == Some("model"))
        .flat_map(|o| &o.choices);
    // Only abbreviate an explicit shared source. Keep the full native model ID for routing.
    let source = choices
        .clone()
        .next()
        .and_then(|first| first.value.split_once('/'))
        .map(|(name, _)| name)
        .filter(|name| {
            !name.is_empty()
                && choices.clone().all(|choice| {
                    let prefix = format!("{name}/");
                    choice.value.starts_with(&prefix) && choice.name.starts_with(&prefix)
                })
        });
    let models = choices
        .map(|choice| {
            let observed = if active_id == Some(choice.value.as_str()) {
                Some(active_thought.clone())
            } else if choice.value.is_empty() {
                None
            } else {
                scope.and_then(|hash| THOUGHT_CACHE.get(&(hash, choice.value.clone())))
            };
            let mut model = talos_config::ProviderModelConfig::new(&choice.value);
            model.name = choice.name.clone();
            model.input = input.to_vec();
            let (reset, default_effort) = match observed {
                Some(obs) => {
                    model.reasoning = !obs.efforts.is_empty();
                    model.reasoning_efforts = Some(obs.efforts);
                    model.reasoning_effort = obs.current.unwrap_or_default();
                    let default_effort = if !model.reasoning
                        || matches!(
                            obs.reset,
                            Some(ReasoningReset::Inherit | ReasoningReset::Off)
                        ) {
                        None
                    } else {
                        obs.current
                    };
                    (obs.reset, default_effort)
                }
                None => {
                    model.reasoning = false;
                    model.reasoning_efforts = Some(Vec::new());
                    (Some(ReasoningReset::Inherit), None)
                }
            };
            let mut info =
                talos_types::ModelInfo::from_provider_model(&provider.provider_id, model);
            if let Some(name) = source {
                info.provider_name = Some(name.to_owned());
                info.model.name = choice.name[name.len() + 1..].to_owned();
            }
            info.reasoning_reset = reset;
            info.selection_capabilities.default_reasoning_effort = default_effort;
            info
        })
        .collect();
    (models, active_thought.current)
}
