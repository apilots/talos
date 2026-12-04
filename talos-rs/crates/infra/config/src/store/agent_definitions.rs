//! Optimistic, atomic updates to the existing executable Agent YAML section.
use super::{nested_mapping, parse_yaml_root, YamlConfigStore};
use crate::AgentDefinitionConfig;
use serde_yaml::Value;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::FileSystem;

impl YamlConfigStore {
    /// Read executable definitions without expanding environment placeholders.
    pub fn load_agent_definitions_raw(&self) -> TalosResult<Vec<AgentDefinitionConfig>> {
        definitions(&parse_yaml_root(&self.read_config_text()?)?)
    }

    /// Atomically replace definitions when the complete previous snapshot still matches.
    /// Unrelated configuration and environment placeholders survive unchanged.
    pub fn save_agent_definitions(
        &self,
        expected: &[AgentDefinitionConfig],
        next: &[AgentDefinitionConfig],
    ) -> TalosResult<()> {
        let _lock = talos_fs::std_fs().with_file_lock(&self.lock_path())?;
        let mut root = parse_yaml_root(&self.read_config_text()?)?;
        verify_snapshot(&definitions(&root)?, expected)?;
        let next = value(next)?;
        let root_map = root
            .as_mapping_mut()
            .ok_or_else(|| TalosError::internal("Config root is not a YAML mapping."))?;
        nested_mapping(root_map, "agent")?.insert(Value::String("agents".into()), next);
        let text = serde_yaml::to_string(&root).map_err(|error| {
            TalosError::internal_with_source("Serialize executable Agent definitions.", error)
        })?;
        talos_fs::std_fs().write_file(&self.config_path, &text)
    }
}
fn definitions(root: &Value) -> TalosResult<Vec<AgentDefinitionConfig>> {
    match root.get("agent").and_then(|agent| agent.get("agents")) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(value) => serde_yaml::from_value(value.clone()).map_err(|error| {
            TalosError::internal_with_source("Read executable Agent definitions.", error)
        }),
    }
}
fn value(definitions: &[AgentDefinitionConfig]) -> TalosResult<Value> {
    serde_yaml::to_value(definitions).map_err(|error| {
        TalosError::internal_with_source("Serialize executable Agent definitions.", error)
    })
}
pub(super) fn verify_snapshot(
    actual: &[AgentDefinitionConfig],
    expected: &[AgentDefinitionConfig],
) -> TalosResult<()> {
    if value(actual)? != value(expected)? {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Agent definitions changed; reload before retrying.",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "agent_definitions_tests.rs"]
mod tests;
