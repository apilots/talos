//! Per-model `thought_level` isolation and bounded capability cache.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use agent_client_protocol::v2::schema;
use sha2::{Digest, Sha256};
use talos_config::ReasoningEffort;
use talos_types::{AgentConfigChoice, AgentConfigOption, AgentConfigValue, ReasoningReset};

const THOUGHT_CACHE_CAPACITY: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ObservedThought {
    efforts: Vec<ReasoningEffort>,
    current: Option<ReasoningEffort>,
    reset: Option<ReasoningReset>,
}

#[derive(Default)]
struct BoundedThoughtCache {
    entries: HashMap<[u8; 32], (u64, ObservedThought)>,
    tick: u64,
}

impl BoundedThoughtCache {
    fn get(&mut self, key: &[u8; 32]) -> Option<ObservedThought> {
        let next = self.tick.wrapping_add(1);
        self.tick = next;
        let (last_used, value) = self.entries.get_mut(key)?;
        *last_used = next;
        Some(value.clone())
    }

    fn insert(&mut self, key: [u8; 32], value: ObservedThought) {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        if let Some(entry) = self.entries.get_mut(&key) {
            *entry = (tick, value);
            return;
        }
        if self.entries.len() >= THOUGHT_CACHE_CAPACITY {
            if let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(k, _)| *k)
            {
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(key, (tick, value));
    }
}

static THOUGHT_CACHE: LazyLock<Mutex<BoundedThoughtCache>> =
    LazyLock::new(|| Mutex::new(BoundedThoughtCache::default()));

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

fn cache_key(
    provider: &crate::ProviderInner,
    workspace: &talos_config::EffectiveWorkspace,
    model_id: &str,
) -> Option<[u8; 32]> {
    if model_id.is_empty() {
        return None;
    }
    serde_json::to_vec(&(
        &provider.state_root,
        &provider.provider_id,
        &provider.launch,
        &workspace.workspace_id,
        &workspace.user_id,
        &workspace.root,
        model_id,
    ))
    .ok()
    .map(|bytes| Sha256::digest(bytes).into())
}

pub(crate) fn record_observed_options(
    provider: &crate::ProviderInner,
    workspace: &talos_config::EffectiveWorkspace,
    options: &[AgentConfigOption],
) {
    let Some(model_id) = active_model_id(options) else {
        return;
    };
    let Some(key) = cache_key(provider, workspace, model_id) else {
        return;
    };
    THOUGHT_CACHE
        .lock()
        .unwrap()
        .insert(key, extract_thought(options));
}

#[allow(dead_code)] // Called at AcpSession boundary post-set_option in Wave 2.
pub(crate) fn record_native_options(
    provider: &crate::ProviderInner,
    workspace: &talos_config::EffectiveWorkspace,
    options: &[schema::SessionConfigOption],
) {
    if let Ok(projected) = super::project(options) {
        record_observed_options(provider, workspace, &projected);
    }
}

pub(crate) fn models(
    provider: &str,
    options: &[AgentConfigOption],
    input: &[talos_types::ModelInputKind],
) -> (Vec<talos_types::ModelInfo>, Option<ReasoningEffort>) {
    models_scoped(None, provider, options, input)
}

#[allow(dead_code)] // Called at AcpProvider::model_catalog boundary in Wave 2.
pub(crate) fn models_for(
    provider: &crate::ProviderInner,
    workspace: &talos_config::EffectiveWorkspace,
    options: &[AgentConfigOption],
    input: &[talos_types::ModelInputKind],
) -> (Vec<talos_types::ModelInfo>, Option<ReasoningEffort>) {
    record_observed_options(provider, workspace, options);
    models_scoped(
        Some((provider, workspace)),
        &provider.provider_id,
        options,
        input,
    )
}

fn models_scoped(
    scope: Option<(&crate::ProviderInner, &talos_config::EffectiveWorkspace)>,
    provider: &str,
    options: &[AgentConfigOption],
    input: &[talos_types::ModelInputKind],
) -> (Vec<talos_types::ModelInfo>, Option<ReasoningEffort>) {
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
            } else {
                scope.and_then(|(provider_inner, workspace)| {
                    let key = cache_key(provider_inner, workspace, &choice.value)?;
                    THOUGHT_CACHE.lock().unwrap().get(&key)
                })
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
            let mut info = talos_types::ModelInfo::from_provider_model(provider, model);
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
