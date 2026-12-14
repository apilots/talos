//! Discover and apply native ACP options.

use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;

use agent_client_protocol::v2::schema::{
    self, SessionConfigKind, SessionConfigOptionCategory as Category, SessionConfigSelectOptions,
};
use agent_client_protocol::Agent;
use moka::future::Cache;
use sha2::{Digest, Sha256};
use talos_agent::AgentResult;
use talos_config::ReasoningEffort;
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    AgentConfigChoice, AgentConfigOption, AgentConfigValue, ModelSelection, ReasoningReset,
};
use tokio::sync::oneshot;

use crate::connection::{Handle, NativeSession, Peer, Session};

pub(crate) async fn discover(
    handle: &Handle,
    workspace: &talos_config::EffectiveWorkspace,
    provider: &crate::AcpProvider,
) -> AgentResult<Vec<AgentConfigOption>> {
    let cwd = &workspace.root;
    let (connection, init) = match &handle.peer {
        Peer::V1(peer) if peer.capabilities.session_capabilities.options.is_some() => {
            return project(&peer.discover(cwd).await?);
        }
        Peer::V1(peer) => {
            if !provider.discover_on_new || !peer.can_close() {
                return Ok(Vec::new());
            }
            // Pre-creation lookups use disposable Providers. Coalesce probes across them:
            // some adapters keep a database even after a successful session/close.
            static PROBES: LazyLock<Cache<[u8; 32], Vec<AgentConfigOption>>> =
                LazyLock::new(|| {
                    Cache::builder()
                        .max_capacity(128)
                        .time_to_live(Duration::from_secs(600))
                        .build()
                });
            let scope = serde_json::to_vec(&(
                &provider.inner.state_root,
                &provider.inner.provider_id,
                &provider.inner.launch,
                &workspace.workspace_id,
                &workspace.user_id,
                cwd,
            ))
            .map_err(|err| TalosError::internal_with_source("Invalid ACP probe scope", err))?;
            return PROBES
                .try_get_with(Sha256::digest(scope).into(), async {
                    project(&peer.probe(cwd).await?)
                })
                .await
                .map_err(|err| (*err).clone());
        }
        Peer::V2(connection, init) => (connection, init),
    };
    if init
        .capabilities
        .session
        .as_ref()
        .and_then(|session| session.options.as_ref())
        .is_none()
    {
        return Ok(Vec::new());
    }
    let response = connection
        .send_request_to(Agent, schema::SessionOptionsRequest::new(cwd.to_path_buf()))
        .block_task()
        .await
        .map_err(crate::sdk_error)?;
    project(&response.config_options)
}

pub(crate) fn project(
    options: &[schema::SessionConfigOption],
) -> AgentResult<Vec<AgentConfigOption>> {
    let mut result = Vec::new();
    let mut ids = HashSet::new();
    for option in options {
        if !ids.insert(&option.config_id) {
            return Err(invalid(format!(
                "Duplicate ACP option ID `{}`",
                option.config_id
            )));
        }
        let mut choices = Vec::new();
        let current = match &option.kind {
            SessionConfigKind::Select(select) => {
                match &select.options {
                    SessionConfigSelectOptions::Ungrouped(items) => {
                        choices.extend(items.iter().map(|item| choice(item, None)));
                    }
                    SessionConfigSelectOptions::Grouped(groups) => {
                        for group in groups {
                            choices
                                .extend(group.options.iter().map(|item| choice(item, Some(group))));
                        }
                    }
                    _ => continue,
                }
                AgentConfigValue::Id(select.current_value.to_string())
            }
            SessionConfigKind::Boolean(toggle) => AgentConfigValue::Boolean(toggle.current_value),
            _ => continue,
        };
        let category = match &option.category {
            Some(Category::Model) => Some("model"),
            Some(Category::ModelConfig) => Some("model_config"),
            Some(Category::ThoughtLevel) => Some("thought_level"),
            Some(Category::Mode) => Some("mode"),
            Some(Category::Speed) => Some("speed"),
            Some(Category::Other(name)) => Some(name.as_str()),
            _ => None,
        };
        result.push(AgentConfigOption {
            id: option.config_id.to_string(),
            name: option.name.clone(),
            description: option.description.clone(),
            category: category.map(str::to_owned),
            current,
            choices,
        });
    }
    Ok(result)
}

fn choice(
    item: &schema::SessionConfigSelectOption,
    group: Option<&schema::SessionConfigSelectGroup>,
) -> AgentConfigChoice {
    AgentConfigChoice {
        value: item.value.to_string(),
        permission_mode: None,
        name: item.name.clone(),
        description: item.description.clone(),
        group: group.map(|group| group.name.clone()),
        group_id: group.map(|group| group.group_id.to_string()),
    }
}

fn reasoning(value: &str) -> Option<ReasoningEffort> {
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

fn reset_choice(option: &AgentConfigOption) -> Option<&AgentConfigChoice> {
    option
        .choices
        .iter()
        .find(|c| matches!(c.value.as_str(), "off" | "none" | "default"))
}

pub(crate) fn models(
    provider: &str,
    options: &[AgentConfigOption],
    input: &[talos_types::ModelInputKind],
) -> (Vec<talos_types::ModelInfo>, Option<ReasoningEffort>) {
    let thought = options
        .iter()
        .find(|o| o.category.as_deref() == Some("thought_level"));
    let efforts: Vec<_> = thought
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
            let mut model = talos_config::ProviderModelConfig::new(&choice.value);
            model.name = choice.name.clone();
            model.input = input.to_vec();
            model.reasoning = !efforts.is_empty();
            model.reasoning_efforts = Some(efforts.clone());
            model.reasoning_effort = current.unwrap_or_default();
            let mut info = talos_types::ModelInfo::from_provider_model(provider, model);
            if let Some(name) = source {
                info.provider_name = Some(name.to_owned());
                info.model.name = choice.name[name.len() + 1..].to_owned();
            }
            info.reasoning_reset = reset;
            info.selection_capabilities.default_reasoning_effort =
                if matches!(reset, Some(ReasoningReset::Inherit | ReasoningReset::Off)) {
                    None
                } else {
                    current
                };
            info
        })
        .collect();
    (models, current)
}

pub(crate) fn current_mode(native: &NativeSession) -> AgentResult<String> {
    let options = native.config_options.lock().unwrap();
    let option = unique_option(&options, "mode")?;
    if let (Some(Category::Mode), SessionConfigKind::Select(select)) =
        (&option.category, &option.kind)
    {
        return Ok(select.current_value.to_string());
    }
    Err(invalid("Expected an ACP permission selector"))
}

pub(crate) async fn apply(
    native: &NativeSession,
    selection: &ModelSelection,
    provider_id: &str,
    mode: Option<&str>,
) -> AgentResult<()> {
    let values = selection
        .agent_options
        .as_ref()
        .filter(|_| selection.model_ref.provider == provider_id)
        .ok_or_else(|| invalid("Model selection belongs to another Provider"))?;
    let session_id = native.session.session_id();
    let model = model_request(
        session_id,
        &native.config_options.lock().unwrap(),
        selection,
    )?;
    if let Some(request) = model {
        set_option(native, request).await?;
    }
    for (key, value) in values {
        let request = {
            let options = native.config_options.lock().unwrap();
            let option = unique_option(&options, key)?;
            if option.category == Some(Category::Mode) {
                return Err(invalid(
                    "Select permissions through the Talos permission mode",
                ));
            }
            option_request(session_id, option, value)?
        };
        if let Some(request) = request {
            set_option(native, request).await?;
        }
    }
    let effort_request = {
        let options = native.config_options.lock().unwrap();
        let projected = project(&options)?;
        let thought = projected
            .iter()
            .find(|o| o.category.as_deref() == Some("thought_level"));
        match (thought, selection.reasoning_effort) {
            (Some(option), effort) if !values.contains_key(&option.id) => {
                let choice = match effort {
                    Some(level) => Some(
                        option
                            .choices
                            .iter()
                            .find(|c| reasoning(&c.value) == Some(level))
                            .ok_or_else(|| invalid("Unsupported reasoning effort"))?,
                    ),
                    None if !selection.model_ref.id.is_empty() => reset_choice(option),
                    None => None,
                };
                if let Some(choice) = choice {
                    request(
                        session_id,
                        unique_option(&options, &option.id)?,
                        &AgentConfigValue::Id(choice.value.clone()),
                    )?
                } else {
                    None
                }
            }
            (_, Some(_)) => return Err(invalid("Missing or conflicting reasoning selector")),
            _ => None,
        }
    };
    if let Some(request) = effort_request {
        set_option(native, request).await?;
    }
    if let Some(id) = mode {
        let request = {
            let options = native.config_options.lock().unwrap();
            let option = unique_option(&options, "mode")?;
            if option.category != Some(Category::Mode) {
                return Err(invalid("Expected an ACP permission selector"));
            }
            request(session_id, option, &AgentConfigValue::Id(id.into()))?
        };
        if let Some(request) = request {
            set_option(native, request).await?;
        }
        if current_mode(native)? != id {
            return Err(invalid("ACP Agent did not apply the selected mode"));
        }
    }
    Ok(())
}

async fn set_option(
    native: &NativeSession,
    request: schema::SetSessionConfigOptionRequest,
) -> AgentResult<()> {
    let options = native.config_options.clone();
    let session = match &native.session {
        Session::V2(session) => session,
        Session::V1(session) => {
            let updated = session
                .set_option(request)
                .await
                .map_err(crate::sdk_error)?;
            *options.lock().unwrap() = updated;
            return Ok(());
        }
    };
    let (ready_tx, ready) = oneshot::channel();
    session
        .connection()
        .send_request_to(Agent, request)
        .on_receiving_result(async move |result| {
            let result = result.map(|response| {
                *options.lock().unwrap() = response.config_options;
            });
            let _ = ready_tx.send(result);
            Ok(())
        })
        .map_err(crate::sdk_error)?;
    ready
        .await
        .map_err(|_| crate::connection::disconnected())?
        .map_err(crate::sdk_error)
}

fn model_request(
    session_id: &schema::SessionId,
    options: &[schema::SessionConfigOption],
    selection: &ModelSelection,
) -> AgentResult<Option<schema::SetSessionConfigOptionRequest>> {
    if selection.model_ref.id.is_empty() {
        return Ok(None);
    }
    let mut models = options
        .iter()
        .filter(|option| option.category == Some(Category::Model));
    let Some(model) = models.next() else {
        return Err(invalid("ACP Agent does not advertise a model selector"));
    };
    if models.next().is_some() {
        return Err(invalid("ACP Agent advertises ambiguous model selectors"));
    }
    let option = unique_option(options, &model.config_id.0)?;
    request(
        session_id,
        option,
        &AgentConfigValue::Id(selection.model_ref.id.clone()),
    )
}

fn option_request(
    session_id: &schema::SessionId,
    option: &schema::SessionConfigOption,
    value: &AgentConfigValue,
) -> AgentResult<Option<schema::SetSessionConfigOptionRequest>> {
    if option.category == Some(Category::Model) {
        return Err(invalid("Select the ACP model through the model ID"));
    }
    request(session_id, option, value)
}

fn unique_option<'a>(
    options: &'a [schema::SessionConfigOption],
    id: &str,
) -> AgentResult<&'a schema::SessionConfigOption> {
    let mut matches = options
        .iter()
        .filter(|option| option.config_id.0.as_ref() == id);
    let Some(option) = matches.next() else {
        return Err(invalid(format!("Unknown ACP option `{id}`")));
    };
    if matches.next().is_some() {
        return Err(invalid(format!("Duplicate ACP option ID `{id}`")));
    }
    Ok(option)
}

fn request(
    session_id: &schema::SessionId,
    option: &schema::SessionConfigOption,
    value: &AgentConfigValue,
) -> AgentResult<Option<schema::SetSessionConfigOptionRequest>> {
    let id = &option.config_id;
    let native = match (&option.kind, value) {
        (SessionConfigKind::Select(select), AgentConfigValue::Id(value)) => {
            let advertised =
                |item: &&schema::SessionConfigSelectOption| item.value.0.as_ref() == value;
            let count = match &select.options {
                SessionConfigSelectOptions::Ungrouped(items) => {
                    items.iter().filter(advertised).count()
                }
                SessionConfigSelectOptions::Grouped(groups) => groups
                    .iter()
                    .flat_map(|group| &group.options)
                    .filter(advertised)
                    .count(),
                _ => 0,
            };
            if count != 1 {
                return Err(invalid(format!(
                    "ACP option `{id}` does not uniquely advertise `{value}`"
                )));
            }
            if select.current_value.0.as_ref() == value {
                return Ok(None);
            }
            schema::SessionConfigOptionValue::Id {
                value: value.clone().into(),
            }
        }
        (SessionConfigKind::Boolean(toggle), AgentConfigValue::Boolean(value)) => {
            if toggle.current_value == *value {
                return Ok(None);
            }
            schema::SessionConfigOptionValue::Boolean { value: *value }
        }
        _ => return Err(invalid(format!("Invalid value type for ACP option `{id}`"))),
    };
    Ok(Some(schema::SetSessionConfigOptionRequest::new(
        session_id.clone(),
        option.config_id.clone(),
        native,
    )))
}

fn invalid(message: impl Into<String>) -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, message)
}

#[cfg(test)]
#[path = "configuration_tests.rs"]
mod tests;
