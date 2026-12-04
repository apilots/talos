//! Optimistic, atomic edits to individual entries in executable Agent YAML.
use super::{parse_yaml_root, YamlConfigStore};
use crate::AgentDefinitionConfig;
use serde_yaml::Value;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::FileSystem;
use yaml_edit::{Document, Mapping, YamlFile};

impl YamlConfigStore {
    /// Read executable definitions without expanding environment placeholders.
    pub fn load_agent_definitions_raw(&self) -> TalosResult<Vec<AgentDefinitionConfig>> {
        definitions(&parse_yaml_root(&self.read_config_text()?)?)
    }

    /// Edit one executable definition when the full previous snapshot still matches.
    /// An index at the end appends a definition. An absent replacement deletes it.
    /// The YAML editor keeps the rest of the document, including comments and placeholders.
    pub fn save_agent_definition(
        &self,
        expected: &[AgentDefinitionConfig],
        index: usize,
        replacement: Option<&AgentDefinitionConfig>,
    ) -> TalosResult<()> {
        let _lock = talos_fs::std_fs().with_file_lock(&self.lock_path())?;
        let text = self.read_config_text()?;
        let root = parse_yaml_root(&text)?;
        let mut next = definitions(&root)?;
        if value(&next)? != value(expected)? {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Agent definitions changed; reload before retrying.",
            ));
        }
        let file: YamlFile = text.parse().map_err(|error| {
            TalosError::internal_with_source("Read editable Agent YAML.", error)
        })?;
        let mapping = file
            .document()
            .and_then(|doc| doc.as_mapping())
            .ok_or_else(invalid_edit)?;
        if let Some(previous) = next.get_mut(index) {
            let sequence = mapping
                .get_mapping("agent")
                .and_then(|agent| agent.get_sequence("agents"))
                .ok_or_else(invalid_edit)?;
            if let Some(replacement) = replacement {
                let entry = sequence
                    .get(index)
                    .and_then(|entry| entry.as_mapping().cloned())
                    .ok_or_else(invalid_edit)?;
                edit_definition(&entry, previous, replacement);
                *previous = replacement.clone();
            } else {
                sequence.remove(index).ok_or_else(invalid_edit)?;
                next.remove(index);
            }
        } else if let Some(replacement) = replacement.filter(|_| index == next.len()) {
            append_definition(&mapping, replacement, next.is_empty())?;
            next.push(replacement.clone());
        } else {
            return Err(invalid_edit());
        }

        let updated = file.to_string();
        let updated_root = parse_yaml_root(&updated)?;
        if value(&definitions(&updated_root)?)? != value(&next)?
            || without_definitions(root) != without_definitions(updated_root)
        {
            return Err(invalid_edit());
        }
        talos_fs::std_fs().write_file(&self.config_path, &updated)
    }
}

fn append_definition(
    root: &Mapping,
    definition: &AgentDefinitionConfig,
    empty: bool,
) -> TalosResult<()> {
    let section = serde_yaml::to_string(&[definition]).map_err(|error| {
        TalosError::internal_with_source("Encode Agent definition YAML.", error)
    })?;
    let doc: Document = section.parse().map_err(|error| {
        TalosError::internal_with_source("Read generated Agent definition.", error)
    })?;
    let sequence = doc.as_sequence().ok_or_else(invalid_edit)?;
    if empty {
        if let Some(agent) = root.get_mapping("agent") {
            agent.set("agents", sequence);
        } else {
            let agent = Mapping::new();
            agent.set("agents", sequence);
            root.set("agent", agent);
        }
    } else {
        let entry = sequence.get(0).ok_or_else(invalid_edit)?;
        root.get_mapping("agent")
            .and_then(|agent| agent.get_sequence("agents"))
            .ok_or_else(invalid_edit)?
            .push(entry);
    }
    Ok(())
}

fn edit_definition(
    entry: &Mapping,
    previous: &AgentDefinitionConfig,
    replacement: &AgentDefinitionConfig,
) {
    if previous.name != replacement.name {
        entry.set("name", replacement.name.as_str());
    }
    if previous.enabled != replacement.enabled {
        entry.set("enabled", replacement.enabled);
    }
    if previous.instructions != replacement.instructions {
        entry.set("instructions", replacement.instructions.as_str());
    }
    if let Some(description) = replacement
        .description
        .as_deref()
        .filter(|text| !text.is_empty())
    {
        if previous.description.as_deref() != Some(description) {
            entry.set("description", description);
        }
    } else {
        entry.remove("description");
    }
    if replacement.provider.is_none() {
        entry.remove("provider");
    }
    entry.remove("revision");
}

fn definitions(root: &Value) -> TalosResult<Vec<AgentDefinitionConfig>> {
    match root.get("agent").and_then(|agent| agent.get("agents")) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(value) => serde_yaml::from_value(value.clone()).map_err(|error| {
            TalosError::internal_with_source("Read executable Agent definitions.", error)
        }),
    }
}

fn without_definitions(mut root: Value) -> Value {
    if let Some(mapping) = root.as_mapping_mut() {
        if let Some(agent) = mapping.get_mut("agent").and_then(Value::as_mapping_mut) {
            agent.remove("agents");
            if agent.is_empty() {
                mapping.remove("agent");
            }
        }
    }
    root
}

fn value(definitions: &[AgentDefinitionConfig]) -> TalosResult<Value> {
    serde_yaml::to_value(definitions).map_err(|error| {
        TalosError::internal_with_source("Encode executable Agent definitions.", error)
    })
}

fn invalid_edit() -> TalosError {
    TalosError::internal("The Agent YAML edit could not preserve the configuration.")
}

#[cfg(test)]
#[path = "agent_definitions_tests.rs"]
mod tests;
