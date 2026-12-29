use serde_json::Value;
use std::path::{Component, Path};

use talos_error::TalosResult;

use crate::{Config, DatabaseType};

const REQUIRED_CONFIG_PATHS: &[&str] = &[
    "workspaces.default_workspace_id",
    "workspaces.definitions",
    "agent.name",
    "gateway.host",
    "gateway.port",
    "gateway.auth",
    "llm.provider",
    "llm.model",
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

pub(crate) fn invalid(message: impl Into<String>) -> talos_error::TalosError {
    talos_error::TalosError::new(talos_error::ErrorCode::InvalidRequest, message)
}

pub(crate) fn require_positive(value: u64, path: &str) -> TalosResult<()> {
    (value > 0)
        .then_some(())
        .ok_or_else(|| invalid(format!("{path} must be > 0")))
}

pub(crate) fn require_resolved(value: &str, path: &str) -> TalosResult<()> {
    if value.trim().is_empty() || is_unresolved_placeholder(value) {
        return Err(invalid(format!(
            "{path} is empty or unresolved placeholder"
        )));
    }
    Ok(())
}

pub(crate) fn require_lt(lhs: u64, rhs: u64, lhs_path: &str, rhs_path: &str) -> TalosResult<()> {
    if lhs >= rhs {
        return Err(invalid(format!("{lhs_path} must be < {rhs_path}")));
    }
    Ok(())
}

pub(crate) fn require_le(lhs: u64, rhs: u64, lhs_path: &str, rhs_path: &str) -> TalosResult<()> {
    if lhs > rhs {
        return Err(invalid(format!("{lhs_path} must be <= {rhs_path}")));
    }
    Ok(())
}

fn validate_cron_field(expr: &str, path: &str) -> TalosResult<()> {
    if expr.trim().is_empty() {
        return Err(invalid(format!("{path} must not be empty")));
    }
    let mut cron = croner::Cron::new(expr);
    cron.with_seconds_required().with_dom_and_dow();
    cron.parse()
        .map(|_| ())
        .map_err(|error| invalid(format!("{path} is invalid: {error}")))
}

// Derive the diagnostic path from the same fields that supply the value.
macro_rules! positive_fields {
    ($root:ident, $($first:ident $(.$rest:ident)*),+ $(,)?) => {
        $(require_positive(
            $root.$first$(.$rest)* as u64,
            concat!(stringify!($first), $(".", stringify!($rest)),*),
        )?;)+
    };
}

pub(crate) fn validate_runtime_config(config: &Config) -> TalosResult<()> {
    crate::parse_timezone(&config.timezone)?;
    config.llm.validate_providers()?;
    config.workspaces.validate(&config.talos_paths())?;

    let profile_retention = &config.automation.profile_usage_retention;
    validate_cron_field(
        &profile_retention.cron,
        "automation.profile_usage_retention.cron",
    )?;
    positive_fields!(
        config,
        automation.profile_usage_retention.retention_days,
        automation.profile_usage_retention.batch_size,
        automation.profile_usage_retention.max_batches,
    );

    let memory_maintenance = &config.automation.dream_memory_maintenance;
    validate_cron_field(
        &memory_maintenance.cron,
        "automation.dream_memory_maintenance.cron",
    )?;
    positive_fields!(
        config,
        automation.dream_memory_maintenance.batch_size,
        automation.dream_memory_maintenance.max_batches,
    );

    require_resolved(&config.agent.name, "agent.name")?;
    for defaults in config.agent.providers.values() {
        defaults.validate()?;
    }
    if let Some(model_ref) = &config.agent.inner_model {
        let provider = model_ref.provider.trim();
        let model = model_ref.id.trim();
        let configured = !provider.is_empty()
            && !model.is_empty()
            && !is_unresolved_placeholder(provider)
            && !is_unresolved_placeholder(model)
            && crate::provider_config_for_llm(&config.llm, provider)
                .is_some_and(|cfg| cfg.models.iter().any(|entry| entry.id == model));
        if !configured {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ProviderUnavailable,
                format!("agent.inner_model is not configured: {provider}:{model}"),
            ));
        }
    }

    positive_fields!(
        config,
        agent.message_queue.max_messages_per_session,
        agent.kernel.tool_parallelism,
        agent.kernel.tool_result_max_bytes,
        agent.kernel.context_compaction_max_bytes,
    );
    config.agent.kernel.tools.environment.validate()?;
    config.agent.kernel.tools.bash.output_log.validate()?;
    if config.agent.kernel.tools.bash.max_output_bytes < 256
        || config.agent.kernel.tool_result_max_bytes < 256
    {
        return Err(invalid(
            "Tool result and local execution output limits must be at least 256 bytes.",
        ));
    }

    positive_fields!(
        config,
        memory.file_list_default_limit,
        memory.file_list_max_limit
    );
    require_lt(
        config.memory.file_list_default_limit as u64,
        config.memory.file_list_max_limit as u64,
        "memory.file_list_default_limit",
        "memory.file_list_max_limit",
    )?;

    let memory_dirname = config.memory.memory_dirname.as_str();
    let mut memory_components = Path::new(memory_dirname).components();
    if memory_dirname.trim() != memory_dirname
        || !matches!(memory_components.next(), Some(Component::Normal(_)))
        || memory_components.next().is_some()
    {
        return Err(invalid(
            "memory.memory_dirname must be one relative directory name",
        ));
    }

    let kernel = &config.agent.kernel;
    positive_fields!(config, agent.kernel.prompt.bootstrap.max_chars_per_file);
    positive_fields!(config, agent.kernel.prompt.window.compaction_buffer_tokens);

    let compaction = &kernel.compaction;
    if compaction.trigger_ratio_percent == 0 || compaction.trigger_ratio_percent >= 100 {
        return Err(invalid(
            "agent.kernel.compaction.trigger_ratio_percent must be in 1..100",
        ));
    }
    if compaction.hard_ratio_percent == 0 || compaction.hard_ratio_percent > 100 {
        return Err(invalid(
            "agent.kernel.compaction.hard_ratio_percent must be in 1..=100",
        ));
    }
    require_lt(
        compaction.trigger_ratio_percent as u64,
        compaction.hard_ratio_percent as u64,
        "agent.kernel.compaction.trigger_ratio_percent",
        "agent.kernel.compaction.hard_ratio_percent",
    )?;

    positive_fields!(
        config,
        agent.kernel.compaction.recent_messages_keep,
        agent.kernel.compaction.recent_messages_max_chars,
        agent.kernel.compaction.compacted_recent_messages_max_chars,
    );
    require_le(
        compaction.compacted_recent_messages_max_chars as u64,
        compaction.recent_messages_max_chars as u64,
        "agent.kernel.compaction.compacted_recent_messages_max_chars",
        "agent.kernel.compaction.recent_messages_max_chars",
    )?;
    positive_fields!(
        config,
        agent.kernel.compaction.compacted_recent_messages_keep,
        agent.kernel.compaction.recent_summaries_keep,
        agent.kernel.compaction.summary_max_chars,
        agent.kernel.compaction.compacted_summary_max_chars,
    );
    require_le(
        compaction.compacted_summary_max_chars as u64,
        compaction.summary_max_chars as u64,
        "agent.kernel.compaction.compacted_summary_max_chars",
        "agent.kernel.compaction.summary_max_chars",
    )?;
    positive_fields!(
        config,
        agent.kernel.compaction.source_recent_messages_limit,
        agent.kernel.compaction.source_recent_tool_results_limit,
        agent.kernel.compaction.tool_output_max_chars,
        agent.kernel.compaction.compacted_tool_output_max_chars,
    );
    require_le(
        compaction.compacted_tool_output_max_chars as u64,
        compaction.tool_output_max_chars as u64,
        "agent.kernel.compaction.compacted_tool_output_max_chars",
        "agent.kernel.compaction.tool_output_max_chars",
    )?;
    positive_fields!(
        config,
        agent.kernel.compaction.source_recent_tool_exchanges_limit,
        agent.kernel.compaction.tool_exchange_max_chars,
        agent.kernel.compaction.compacted_tool_exchange_max_chars,
    );
    require_le(
        compaction.compacted_tool_exchange_max_chars as u64,
        compaction.tool_exchange_max_chars as u64,
        "agent.kernel.compaction.compacted_tool_exchange_max_chars",
        "agent.kernel.compaction.tool_exchange_max_chars",
    )?;
    positive_fields!(
        config,
        agent.kernel.compaction.retrieved_memories_keep,
        agent.kernel.compaction.retrieved_memory_max_chars,
        agent.kernel.compaction.compacted_retrieved_memory_max_chars,
    );
    require_le(
        compaction.compacted_retrieved_memory_max_chars as u64,
        compaction.retrieved_memory_max_chars as u64,
        "agent.kernel.compaction.compacted_retrieved_memory_max_chars",
        "agent.kernel.compaction.retrieved_memory_max_chars",
    )?;
    if let Some(model) = compaction.model.as_ref() {
        require_resolved(model, "agent.kernel.compaction.model")?;
    }

    positive_fields!(config, agent.kernel.output.max_tokens);
    positive_fields!(config, agent.kernel.output.upper_limit);
    require_le(
        kernel.output.max_tokens as u64,
        kernel.output.upper_limit as u64,
        "agent.kernel.output.max_tokens",
        "agent.kernel.output.upper_limit",
    )?;

    match &kernel.prompt.window.reserved_output_tokens {
        crate::ReservedOutputPolicy::UseModelDefault => {}
        crate::ReservedOutputPolicy::Fixed { tokens } => {
            require_positive(
                *tokens as u64,
                "agent.kernel.prompt.window.reserved_output_tokens.fixed.tokens",
            )?;
        }
        crate::ReservedOutputPolicy::Ratio {
            numerator,
            denominator,
        } => {
            if *numerator == 0 || *denominator == 0 {
                return Err(invalid(
                    "agent.kernel.prompt.window.reserved_output_tokens.ratio must be > 0",
                ));
            }
        }
    }

    require_resolved(&config.gateway.host, "gateway.host")?;
    positive_fields!(config, gateway.port);
    if config.gateway.auth && config.cloud.api_base_url.trim().is_empty() {
        return Err(invalid(
            "cloud.api_base_url must not be empty when gateway.auth=true",
        ));
    }
    if config.gateway.auth && config.cloud.web_base_url.trim().is_empty() {
        return Err(invalid(
            "cloud.web_base_url must not be empty when gateway.auth=true",
        ));
    }
    if config.gateway.auth && config.cloud.auth.introspection_cache_ttl_seconds == 0 {
        return Err(invalid(
            "cloud.auth.introspection_cache_ttl_seconds must be > 0",
        ));
    }

    config.connections.validate()?;
    config.git.validate()?;
    config.worktree.validate()?;

    require_resolved(&config.logging.level, "logging.level")?;
    require_resolved(&config.logging.format, "logging.format")?;
    if config.logging.format != "text" && config.logging.format != "json" {
        return Err(invalid("logging.format must be one of: text, json"));
    }
    if config.storage.database_type != DatabaseType::Sqlite {
        return Err(invalid(format!(
            "unsupported storage.database_type: {}",
            config.storage.database_type
        )));
    }
    require_resolved(
        &config.storage.connection_string,
        "storage.connection_string",
    )?;
    positive_fields!(config, storage.max_connections);
    config.storage.files.validate()?;
    Ok(())
}
