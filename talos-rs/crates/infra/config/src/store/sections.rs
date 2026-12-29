use serde::de::DeserializeOwned;
use serde::Serialize;
use talos_error::{TalosError, TalosResult};
use talos_fs::FileSystem;

use super::{nested_mapping, parse_yaml_root, replace_top_level_section, YamlConfigStore};
use crate::{BrowserPreferencesConfig, GitConfig, SessionMessageSendPolicy, WorktreeConfig};

pub(super) fn load_top_level<T: DeserializeOwned + Default>(
    store: &YamlConfigStore,
    key: &str,
) -> TalosResult<T> {
    let root = parse_yaml_root(&store.read_config_text()?)?;
    match root.get(key) {
        None | Some(serde_yaml::Value::Null) => Ok(T::default()),
        Some(value) => serde_yaml::from_value(value.clone()).map_err(|error| {
            TalosError::internal_with_source(
                format!("Failed to deserialize `{key}` configuration."),
                error,
            )
        }),
    }
}

pub(super) fn save_top_level<T: Serialize>(
    store: &YamlConfigStore,
    key: &str,
    value: &T,
) -> TalosResult<()> {
    let _lock = talos_fs::std_fs().with_file_lock(&store.lock_path())?;
    let mut root = parse_yaml_root(&store.read_config_text()?)?;
    let yaml_value = serde_yaml::to_value(value).map_err(|error| {
        TalosError::internal_with_source(
            format!("Failed to serialize `{key}` configuration."),
            error,
        )
    })?;
    replace_top_level_section(&mut root, key, yaml_value)?;
    let output = serde_yaml::to_string(&root).map_err(|error| {
        TalosError::internal_with_source("Failed to serialize YAML configuration.", error)
    })?;
    talos_fs::std_fs().write_file(&store.config_path, &output)
}

pub(super) fn load_browser(store: &YamlConfigStore) -> TalosResult<BrowserPreferencesConfig> {
    load_top_level(store, "browser")
}

pub(super) fn save_browser(
    store: &YamlConfigStore,
    config: &BrowserPreferencesConfig,
) -> TalosResult<BrowserPreferencesConfig> {
    save_top_level(store, "browser", config)?;
    Ok(config.clone())
}

pub(super) fn load_git(store: &YamlConfigStore) -> TalosResult<GitConfig> {
    let config: GitConfig = load_top_level(store, "git")?;
    config.validate()?;
    Ok(config)
}

pub(super) fn save_git(store: &YamlConfigStore, config: &GitConfig) -> TalosResult<GitConfig> {
    config.validate()?;
    save_top_level(store, "git", config)?;
    Ok(config.clone())
}

pub(super) fn load_worktree(store: &YamlConfigStore) -> TalosResult<WorktreeConfig> {
    let config: WorktreeConfig = load_top_level(store, "worktree")?;
    let normalized = config.normalized();
    normalized.validate()?;
    Ok(normalized)
}

pub(super) fn save_worktree(
    store: &YamlConfigStore,
    config: &WorktreeConfig,
) -> TalosResult<WorktreeConfig> {
    let normalized = config.normalized();
    normalized.validate()?;
    save_top_level(store, "worktree", &normalized)?;
    Ok(normalized)
}

pub(super) fn load_session_message_send_policy(
    store: &YamlConfigStore,
) -> TalosResult<SessionMessageSendPolicy> {
    let root = parse_yaml_root(&store.read_config_text()?)?;
    let value = root["agent"]["message_queue"].get("default_send_policy");
    match value {
        None => Ok(SessionMessageSendPolicy::default()),
        Some(value) => serde_yaml::from_value(value.clone()).map_err(|error| {
            TalosError::internal_with_source("Invalid session message send policy.", error)
        }),
    }
}

pub(super) fn save_session_message_send_policy(
    store: &YamlConfigStore,
    policy: SessionMessageSendPolicy,
) -> TalosResult<()> {
    let _lock = talos_fs::std_fs().with_file_lock(&store.lock_path())?;
    let mut root = parse_yaml_root(&store.read_config_text()?)?;
    let root_map = root
        .as_mapping_mut()
        .ok_or_else(|| TalosError::internal("config file root is not a yaml mapping"))?;
    let agent = nested_mapping(root_map, "agent")?;
    let queue = nested_mapping(agent, "message_queue")?;
    let value = serde_yaml::to_value(policy).map_err(|error| {
        TalosError::internal_with_source("Failed to serialize session message send policy.", error)
    })?;
    queue.insert("default_send_policy".into(), value);
    let output = serde_yaml::to_string(&root).map_err(|error| {
        TalosError::internal_with_source("Failed to serialize YAML configuration.", error)
    })?;
    talos_fs::std_fs().write_file(&store.config_path, &output)
}
