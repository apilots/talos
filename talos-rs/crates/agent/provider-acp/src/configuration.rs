//! Discover and apply native ACP options without creating a Session for discovery.

use std::collections::HashSet;
use std::path::Path;

use agent_client_protocol::v2::schema::{
    self, SessionConfigKind, SessionConfigOptionCategory as Category, SessionConfigSelectOptions,
};
use agent_client_protocol::Agent;
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::{AgentConfigChoice, AgentConfigOption, AgentConfigValue, ModelSelection};
use tokio::sync::oneshot;

use crate::connection::{Handle, NativeSession, Peer, Session};

pub(crate) async fn discover(handle: &Handle, cwd: &Path) -> AgentResult<Vec<AgentConfigOption>> {
    let (connection, init) = match &handle.peer {
        Peer::V1(peer) => return project(&peer.discover(cwd).await?),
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
    let mut modes = Vec::new();
    for (key, value) in values {
        let request = {
            let options = native.config_options.lock().unwrap();
            let option = unique_option(&options, key)?;
            if option.category == Some(Category::Mode) {
                modes.push((key, value));
            }
            option_request(session_id, option, value)?
        };
        if let Some(request) = request {
            set_option(native, request).await?;
        }
    }
    // An agent can acknowledge a change but fall back to a different mode.
    // Check the final snapshot because later options can also change the mode.
    let options = native.config_options.lock().unwrap();
    for (key, value) in modes {
        let option = unique_option(&options, key)?;
        if option.category != Some(Category::Mode) || request(session_id, option, value)?.is_some()
        {
            return Err(invalid(format!(
                "ACP Agent did not apply the selected mode `{key}`"
            )));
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
    if selection.reasoning_effort.is_some() {
        return Err(invalid(
            "ACP reasoning requires an advertised native option",
        ));
    }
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
