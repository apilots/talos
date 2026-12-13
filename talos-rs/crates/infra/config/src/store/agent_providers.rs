use super::{nested_mapping, parse_yaml_root};
use crate::{AgentProviderDefaults, AgentProviderKind};
use serde_yaml::Value;
use std::collections::BTreeMap;
use talos_error::{TalosError, TalosResult};
use yaml_edit::{Mapping, YamlFile};

pub(super) fn load(text: &str) -> TalosResult<BTreeMap<AgentProviderKind, AgentProviderDefaults>> {
    let root = parse_yaml_root(text)?;
    let Some(value) = root["agent"].get("providers") else {
        return Ok(BTreeMap::new());
    };
    let providers: BTreeMap<AgentProviderKind, AgentProviderDefaults> =
        serde_yaml::from_value(value.clone()).map_err(|error| {
            TalosError::internal_with_source("Read Agent Provider defaults.", error)
        })?;
    for defaults in providers.values() {
        defaults.validate()?;
    }
    Ok(providers)
}

pub(super) fn edit(
    text: &str,
    kind: AgentProviderKind,
    defaults: Option<&AgentProviderDefaults>,
) -> TalosResult<String> {
    let mut expected = parse_yaml_root(text)?;
    let root = expected.as_mapping_mut().ok_or_else(invalid_edit)?;
    let providers = nested_mapping(nested_mapping(root, "agent")?, "providers")?;
    let key = serde_yaml::to_value(kind)
        .map_err(|error| TalosError::internal_with_source("Encode Agent Provider kind.", error))?;
    let name = key.as_str().ok_or_else(invalid_edit)?;
    let file: YamlFile = text
        .parse()
        .map_err(|error| TalosError::internal_with_source("Read editable Agent YAML.", error))?;
    let mapping = file
        .document()
        .and_then(|document| document.as_mapping())
        .ok_or_else(invalid_edit)?;
    let entries = mapping
        .entry("agent")
        .or_insert_mapping()
        .entry("providers")
        .or_insert_mapping();
    if let Some(defaults) = defaults {
        defaults.validate()?;
        let value = serde_yaml::to_value(defaults).map_err(|error| {
            TalosError::internal_with_source("Encode Agent Provider defaults.", error)
        })?;
        let previous = providers.get(&key).unwrap_or(&Value::Null);
        let entry = entries.entry(name).or_insert_mapping();
        edit_fields(&entry, previous, &value)?;
        providers.insert(key, value);
    } else {
        if providers.remove(&key).is_none() {
            return Ok(text.to_owned());
        }
        entries.remove(name).ok_or_else(invalid_edit)?;
    }

    let updated = file.to_string();
    if parse_yaml_root(&updated)? != expected {
        return Err(invalid_edit());
    }
    Ok(updated)
}

// Updating just the changed fields keeps comments and scalar spelling inside the entry.
fn edit_fields(entry: &Mapping, previous: &Value, next: &Value) -> TalosResult<()> {
    let fields = next.as_mapping().ok_or_else(invalid_edit)?;
    for (key, value) in fields {
        let key = key.as_str().ok_or_else(invalid_edit)?;
        if previous[key] == *value {
            continue;
        }
        if let Some(text) = value.as_str() {
            entry.set(key, text);
        } else {
            edit_fields(&entry.entry(key).or_insert_mapping(), &previous[key], value)?;
        }
    }
    if let Some(old) = previous.as_mapping() {
        for key in old.keys().filter(|key| !fields.contains_key(key)) {
            entry.remove(key.as_str().ok_or_else(invalid_edit)?);
        }
    }
    Ok(())
}

fn invalid_edit() -> TalosError {
    TalosError::internal("The Agent Provider edit could not preserve the configuration.")
}
