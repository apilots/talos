use serde_json::Value;
use std::path::{Component, Path};

use talos_error::TalosResult;

use crate::{Config, DatabaseType};

const REQUIRED_CONFIG_PATHS: &[&str] = &[
    "worker.workspaces.default_workspace_id",
    "worker.workspaces.definitions",
    "worker.agent.name",
    "server.gateway.host",
    "server.gateway.port",
    "server.gateway.auth",
    "worker.llm.provider",
    "worker.llm.model",
];

const FORBIDDEN_CONFIG_PATHS: &[&str] = &["logging.file", "storage.connection_string"];

pub(crate) fn validate_required_paths(root: &Value) -> TalosResult<()> {
    use talos_error::TalosError;

    let missing: Vec<&str> = REQUIRED_CONFIG_PATHS
        .iter()
        .copied()
        .filter(|path| !has_json_path(root, path))
        .collect();

    if missing.is_empty() {
        return Ok(());
    }

    Err(TalosError::new(
        talos_error::ErrorCode::InvalidRequest,
        format!("missing required config key(s): {}", missing.join(", ")),
    ))
}

pub(crate) fn validate_forbidden_paths(root: &Value) -> TalosResult<()> {
    use talos_error::TalosError;

    let present: Vec<&str> = FORBIDDEN_CONFIG_PATHS
        .iter()
        .copied()
        .filter(|path| has_json_path(root, path))
        .collect();

    if present.is_empty() {
        return Ok(());
    }

    Err(TalosError::new(
        talos_error::ErrorCode::InvalidRequest,
        format!(
            "config key(s) are derived from talos_home and cannot be configured directly: {}",
            present.join(", ")
        ),
    ))
}

fn has_json_path(root: &Value, path: &str) -> bool {
    let mut node = root;
    for seg in path.split('.') {
        match node {
            Value::Object(map) => {
                let Some(next) = map.get(seg) else {
                    return false;
                };
                node = next;
            }
            _ => return false,
        }
    }
    true
}

pub(crate) fn is_unresolved_placeholder(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.starts_with("${") && trimmed.ends_with('}')
}

pub(crate) fn validate_runtime_config(config: &Config) -> TalosResult<()> {
    use talos_error::TalosError;

    crate::parse_timezone(&config.common.timezone)?;
    config.worker.llm.validate_providers()?;
    config.storage.worker_execution.validate()?;
    if config.storage.max_connections == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "storage.max_connections must be positive.",
        ));
    }
    config.common.cloud.relay.validate()?;
    config.server.relay.validate()?;
    config.worker.workspaces.validate(&config.talos_paths())?;

    let profile_retention = &config.management.automation.profile_usage_retention;
    if profile_retention.cron.trim().is_empty() {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "management.automation.profile_usage_retention.cron must not be empty".to_string(),
        ));
    }
    let mut cron = croner::Cron::new(&profile_retention.cron);
    cron.with_seconds_required().with_dom_and_dow();
    cron.parse().map_err(|error| {
        TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!("management.automation.profile_usage_retention.cron is invalid: {error}"),
        )
    })?;
    if profile_retention.retention_days == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "management.automation.profile_usage_retention.retention_days must be > 0".to_string(),
        ));
    }
    if profile_retention.batch_size == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "management.automation.profile_usage_retention.batch_size must be > 0".to_string(),
        ));
    }
    if profile_retention.max_batches == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "management.automation.profile_usage_retention.max_batches must be > 0".to_string(),
        ));
    }

    let memory_maintenance = &config.management.automation.dream_memory_maintenance;
    if memory_maintenance.cron.trim().is_empty() {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "management.automation.dream_memory_maintenance.cron must not be empty".to_string(),
        ));
    }
    let mut cron = croner::Cron::new(&memory_maintenance.cron);
    cron.with_seconds_required().with_dom_and_dow();
    cron.parse().map_err(|error| {
        TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!("management.automation.dream_memory_maintenance.cron is invalid: {error}"),
        )
    })?;
    if memory_maintenance.batch_size == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "management.automation.dream_memory_maintenance.batch_size must be > 0".to_string(),
        ));
    }
    if memory_maintenance.max_batches == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "management.automation.dream_memory_maintenance.max_batches must be > 0".to_string(),
        ));
    }

    if config.worker.agent.name.trim().is_empty()
        || is_unresolved_placeholder(&config.worker.agent.name)
    {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "worker.agent.name is empty or unresolved placeholder".to_string(),
        ));
    }
    if let Some(model_ref) = &config.worker.agent.inner_model {
        let provider = model_ref.provider.trim();
        let model = model_ref.id.trim();
        let configured = !provider.is_empty()
            && !model.is_empty()
            && !is_unresolved_placeholder(provider)
            && !is_unresolved_placeholder(model)
            && crate::provider_config_for_llm(&config.worker.llm, provider)
                .is_some_and(|config| config.models.iter().any(|entry| entry.id == model));
        if !configured {
            return Err(TalosError::new(
                talos_error::ErrorCode::ProviderUnavailable,
                format!("worker.agent.inner_model is not configured: {provider}:{model}"),
            ));
        }
    }
    if config.management.message_queue.max_messages_per_session == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "management.message_queue.max_messages_per_session must be > 0".to_string(),
        ));
    }
    config.worker.agent.kernel.validate("worker.agent.kernel")?;
    for (index, definition) in config.worker.agents.iter().enumerate() {
        if let Some(crate::AgentProviderConfig::Kernel { kernel }) = &definition.provider {
            kernel.validate(&format!("worker.agents[{index}].provider.kernel"))?;
        }
    }
    let directory = &config.common.cloud.computer_directory;
    if directory.refresh_interval_seconds == 0
        || directory.rpc_timeout_seconds == 0
        || directory.max_concurrent_requests == 0
        || directory.max_age_seconds < directory.refresh_interval_seconds
    {
        return Err(TalosError::new(talos_error::ErrorCode::InvalidRequest,
            "common.cloud.computer_directory requires positive refresh/RPC/concurrency values and max_age_seconds >= refresh_interval_seconds."));
    }
    for (path, seconds) in [
        (
            "management.background_task_drain_timeout_seconds",
            config.management.background_task_drain_timeout_seconds,
        ),
        (
            "worker.browser_bootstrap_interval_seconds",
            config.worker.browser_bootstrap_interval_seconds,
        ),
        (
            "worker.memory.reflection_timeout_seconds",
            config.worker.memory.reflection_timeout_seconds,
        ),
    ] {
        if seconds == 0 {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("{path} must be positive."),
            ));
        }
    }
    if config.worker.memory.reflection_text_max_chars == 0
        || config.worker.memory.reflection_text_max_chars
            > crate::MemoryConfig::MAX_REFLECTION_TEXT_CHARS
    {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!(
                "worker.memory.reflection_text_max_chars must be in 1..={}.",
                crate::MemoryConfig::MAX_REFLECTION_TEXT_CHARS
            ),
        ));
    }
    if config.worker.memory.file_list_default_limit == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "worker.memory.file_list_default_limit must be > 0".to_string(),
        ));
    }
    if config.worker.memory.file_list_max_limit == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "worker.memory.file_list_max_limit must be > 0".to_string(),
        ));
    }
    if config.worker.memory.file_list_default_limit >= config.worker.memory.file_list_max_limit {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "worker.memory.file_list_default_limit must be < memory.file_list_max_limit"
                .to_string(),
        ));
    }
    let memory_dirname = config.worker.memory.memory_dirname.as_str();
    let mut memory_components = Path::new(memory_dirname).components();
    if memory_dirname.trim() != memory_dirname
        || !matches!(memory_components.next(), Some(Component::Normal(_)))
        || memory_components.next().is_some()
    {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "worker.memory.memory_dirname must be one relative directory name".to_string(),
        ));
    }
    if config.server.gateway.host.trim().is_empty()
        || is_unresolved_placeholder(&config.server.gateway.host)
    {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "server.gateway.host is empty or unresolved placeholder".to_string(),
        ));
    }
    if config.server.gateway.port == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "server.gateway.port must be > 0".to_string(),
        ));
    }
    if config.server.gateway.auth && config.common.cloud.api_base_url.trim().is_empty() {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "common.cloud.api_base_url must not be empty when gateway.auth=true".to_string(),
        ));
    }
    if config.server.gateway.auth && config.common.cloud.web_base_url.trim().is_empty() {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "common.cloud.web_base_url must not be empty when gateway.auth=true".to_string(),
        ));
    }
    if let Some(control) = &config.server.control_plane {
        control.validate(&config.server.gateway)?;
    }
    if let Some(registration) = &config.worker.registration {
        registration.validate()?;
    }
    config.server.validate(config)?;

    if config.logging.level.trim().is_empty() || is_unresolved_placeholder(&config.logging.level) {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "logging.level is empty or unresolved placeholder".to_string(),
        ));
    }
    if config.logging.format.trim().is_empty() || is_unresolved_placeholder(&config.logging.format)
    {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "logging.format is empty or unresolved placeholder".to_string(),
        ));
    }
    if config.logging.format != "text" && config.logging.format != "json" {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "logging.format must be one of: text, json".to_string(),
        ));
    }

    if config.storage.database_type != DatabaseType::Sqlite {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!(
                "unsupported storage.database_type: {}",
                config.storage.database_type
            ),
        ));
    }
    if config.storage.connection_string.trim().is_empty()
        || is_unresolved_placeholder(&config.storage.connection_string)
    {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "storage.connection_string is empty or unresolved placeholder".to_string(),
        ));
    }
    if config.storage.max_connections == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "storage.max_connections must be > 0".to_string(),
        ));
    }
    config.storage.files.validate()?;

    Ok(())
}
