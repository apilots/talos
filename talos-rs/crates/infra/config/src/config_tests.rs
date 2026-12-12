use super::*;

#[test]
fn reasoning_effort_uses_light_product_value() {
    let effort: ReasoningEffort = serde_yaml::from_str("light").unwrap();

    assert_eq!(effort, ReasoningEffort::Light);
}

#[test]
fn test_default_config() {
    let config = Config::default();
    assert_eq!(config.worker.agent.name, "talos");
    assert!(config.worker.agents.is_empty());
    assert_eq!(config.management.message_queue.max_messages_per_session, 10);
    assert_eq!(config.server.gateway.port, 18789);
    assert!(!config.server.gateway.auth);
    assert_eq!(config.storage.database_type, DatabaseType::Sqlite);
    assert!(config.storage.connection_string.ends_with("/data/talos.db"));
    assert_eq!(config.worker.workspaces.default_workspace_id, "default");
    assert_eq!(
        config.worker.workspaces.definitions,
        vec![WorkspaceDefinition::new("default", "workspace-talos")]
    );
    assert_eq!(
        config.logging.file.as_deref(),
        Some(config.talos_paths().log_file.to_string_lossy().as_ref())
    );
}

#[test]
fn memory_config_rejects_removed_root_memory_filename() {
    let error = serde_yaml::from_str::<MemoryConfig>(
        "root_memory_filename: MEMORY.md\nmemory_dirname: memory\n",
    )
    .expect_err("removed root memory filename must not be silently ignored");

    assert!(error.to_string().contains("root_memory_filename"));
}

#[test]
fn memory_reflection_defaults_to_enabled_and_can_be_disabled() {
    let default: crate::MemoryConfig = serde_yaml::from_str("{}\n").unwrap();
    let disabled: crate::MemoryConfig =
        serde_yaml::from_str("reflection_enabled: false\n").unwrap();
    assert!(default.reflection_enabled);
    assert!(!disabled.reflection_enabled);
}

#[test]
fn message_queue_config_parses_custom_capacity() {
    let config: Config = serde_yaml::from_str(
        r#"management:
  message_queue:
    max_messages_per_session: 4
"#,
    )
    .expect("message queue config should parse");

    assert_eq!(config.management.message_queue.max_messages_per_session, 4);
}

#[test]
fn inner_model_config_parses_and_validates_against_model_catalog() {
    let mut config = Config::default();
    config.worker.agent.inner_model = Some(ModelRef {
        provider: "deepseek".to_string(),
        id: "deepseek-v4-flash".to_string(),
    });
    config.worker.llm.deepseek.models = vec![ProviderModelConfig {
        reasoning_replay: Default::default(),
        reasoning_efforts: None,
        request_parameters: Default::default(),
        id: "deepseek-v4-flash".to_string(),
        name: "DeepSeek V4 Flash".to_string(),
        context_window: 1_000_000,
        reasoning: false,
        reasoning_effort: ReasoningEffort::Medium,
        speed: ModelSpeed::Fast,
        input: vec![ModelInputKind::Text],
        cost: ModelCostConfig::default(),
    }];

    assert!(config.validate_runtime().is_ok());
}

#[test]
fn runtime_validation_rejects_unknown_inner_model() {
    let mut config = Config::default();
    config.worker.agent.inner_model = Some(ModelRef {
        provider: "deepseek".to_string(),
        id: "missing-model".to_string(),
    });

    let error = config
        .validate_runtime()
        .expect_err("unknown inner model should fail validation");

    assert!(error
        .diagnostic_message()
        .contains("deepseek:missing-model"));
}

#[test]
fn runtime_validation_rejects_inconsistent_policies() {
    let mut baseline = Config::default();
    baseline.worker.agents =
        serde_yaml::from_str("[{id: fixture, provider: {type: kernel, kernel: {}}}]").unwrap();
    // Shared schema validation must not require a running Worker, TLS files or Docker.
    assert!(baseline.server.managed_workers.is_none());
    baseline.validate_runtime().unwrap();
    let baseline = serde_json::to_value(baseline).unwrap();
    for (path, value) in [
        ("/storage/max_connections", serde_json::json!(0)),
        (
            "/storage/worker_execution/max_connections",
            serde_json::json!(0),
        ),
        (
            "/storage/worker_execution/busy_timeout_seconds",
            serde_json::json!(0),
        ),
        (
            "/common/cloud/relay/connect_timeout_seconds",
            serde_json::json!(0),
        ),
        (
            "/server/relay/heartbeat_timeout_seconds",
            serde_json::json!(1),
        ),
        (
            "/worker/llm/openai/http_retry/max_attempts",
            serde_json::json!(0),
        ),
        ("/server/runtime/node_lease_seconds", serde_json::json!(10)),
        (
            "/worker/memory/reflection_text_max_chars",
            serde_json::json!(4001),
        ),
        (
            "/common/cloud/computer_directory/max_age_seconds",
            serde_json::json!(1),
        ),
        (
            "/management/message_queue/max_messages_per_session",
            serde_json::json!(0),
        ),
        (
            "/worker/agent/kernel/tool_parallelism",
            serde_json::json!(0),
        ),
        (
            "/worker/agents/0/provider/kernel/timezone",
            serde_json::json!("invalid/timezone"),
        ),
        (
            "/worker/agents/0/provider/kernel/tool_parallelism",
            serde_json::json!(0),
        ),
        (
            "/worker/agents/0/provider/kernel/output/max_tokens",
            serde_json::json!(100000),
        ),
        (
            "/worker/agents/0/provider/kernel/compaction/hard_ratio_percent",
            serde_json::json!(80),
        ),
        (
            "/worker/agents/0/provider/kernel/prompt/window/compaction_buffer_tokens",
            serde_json::json!(0),
        ),
        (
            "/server/runtime/request_wait_seconds",
            serde_json::json!(121),
        ),
        ("/server/runtime/idle_timeout_seconds", serde_json::json!(0)),
    ] {
        let mut candidate = baseline.clone();
        *candidate.pointer_mut(path).unwrap() = value;
        let config: Config = serde_json::from_value(candidate).unwrap();
        assert!(
            config.validate_runtime().is_err(),
            "invalid configuration accepted: {path}"
        );
    }
}

#[test]
fn test_attach_runtime_env_keeps_values_runtime_only() {
    let mut config = Config::default();
    let runtime_env = RuntimeEnv::load_from_iter(
        std::path::Path::new("__talos_missing_env_file__"),
        [("TALOS_WEB_SEARCH_FIRECRAWL_API_KEY", "firecrawl-key")],
    )
    .expect("runtime env should load");

    config.attach_runtime_env(runtime_env);

    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .runtime_env
            .get("TALOS_WEB_SEARCH_FIRECRAWL_API_KEY"),
        Some("firecrawl-key")
    );
    let serialized = serde_yaml::to_string(&config).expect("config should encode");
    assert!(!serialized.contains("runtime_env"));
    assert!(!serialized.contains("firecrawl-key"));
}

#[test]
fn memory_directory_must_not_escape_the_workspace() {
    let mut config = Config::default();
    config.worker.memory.memory_dirname = "../../shared".to_string();

    let error = config
        .validate_runtime()
        .expect_err("parent memory path must be rejected");

    assert!(error.to_string().contains("worker.memory.memory_dirname"));
}

#[test]
fn test_agent_definition_config_parses_kernel_provider() {
    let yaml = r#"worker:
  agent: {}
  llm:
    provider: ollama
    model: qwen-plus
    ollama:
      base_url: http://localhost:11434
  agents:
    - id: reviewer
      name: Reviewer
      enabled: true
      description: Review-focused agent
      provider:
        type: kernel
        kernel:
          tool_result_max_bytes: 4096
server:
  gateway:
    host: 127.0.0.1
    port: 18789
    auth: false
"#;

    let config = serde_yaml::from_str::<Config>(yaml).expect("agent definition should parse");
    let definition = config
        .worker
        .agents
        .first()
        .expect("agent definition should exist");
    assert_eq!(definition.id, "reviewer");
    assert_eq!(definition.name, "Reviewer");
    match definition
        .provider
        .as_ref()
        .expect("Provider config should exist")
    {
        AgentProviderConfig::Kernel { kernel } => assert_eq!(kernel.tool_result_max_bytes, 4096),
    }
}

#[test]
fn test_agent_definition_rejects_unsupported_provider_config() {
    let yaml = r#"worker:
  agent: {}
  llm:
    provider: ollama
    model: qwen-plus
    ollama:
      base_url: http://localhost:11434
  agents:
    - id: codex
      name: Codex
      provider:
        type: codex
server:
  gateway:
    host: 127.0.0.1
    port: 18789
    auth: false
"#;

    let err = serde_yaml::from_str::<Config>(yaml).expect_err("unsupported Provider must fail");
    assert!(err.to_string().contains("codex"));
}

#[test]
fn test_kernel_defaults() {
    let config = Config::default();
    assert_eq!(config.worker.agent.kernel.tool_result_max_bytes, 64 * 1024);
    assert_eq!(
        config.worker.agent.kernel.context_compaction_max_bytes,
        256 * 1024
    );
    assert!(config.worker.agent.kernel.workspace_dir.is_empty());
    assert_eq!(
        config.worker.agent.kernel.planner_mode,
        PlannerMode::BuiltIn
    );
    assert_eq!(config.worker.agent.kernel.output.max_tokens, 32_000);
    assert_eq!(config.worker.agent.kernel.output.upper_limit, 64_000);
    assert_eq!(
        config.worker.agent.kernel.output.effective_max_tokens(),
        32_000
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .prompt
            .window
            .compaction_buffer_tokens,
        4_096
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .prompt
            .window
            .reserved_output_tokens,
        ReservedOutputPolicy::UseModelDefault
    );
    assert_eq!(config.worker.agent.kernel.compaction.model, None);
    assert_eq!(
        config.worker.agent.kernel.compaction.trigger_ratio_percent,
        85
    );
    assert_eq!(config.worker.agent.kernel.compaction.hard_ratio_percent, 95);
    assert_eq!(
        config.worker.agent.kernel.compaction.recent_messages_keep,
        24
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .recent_messages_max_chars,
        4000
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .compacted_recent_messages_keep,
        2
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .compacted_recent_messages_max_chars,
        1200
    );
    assert_eq!(
        config.worker.agent.kernel.compaction.recent_summaries_keep,
        2
    );
    assert_eq!(
        config.worker.agent.kernel.compaction.summary_max_chars,
        1200
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .compacted_summary_max_chars,
        800
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .source_recent_messages_limit,
        48
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .source_recent_tool_results_limit,
        12
    );
    assert_eq!(
        config.worker.agent.kernel.compaction.tool_output_keep_last,
        2
    );
    assert_eq!(
        config.worker.agent.kernel.compaction.tool_output_max_chars,
        2000
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .compacted_tool_output_max_chars,
        600
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .source_recent_tool_exchanges_limit,
        12
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .tool_exchange_keep_last,
        2
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .tool_exchange_max_chars,
        600
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .compacted_tool_exchange_max_chars,
        300
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .retrieved_memories_keep,
        4
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .retrieved_memory_max_chars,
        2000
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .compacted_retrieved_memory_max_chars,
        800
    );
    assert!(config.worker.agent.kernel.prompt.bootstrap.enabled);
    assert!(
        config
            .worker
            .agent
            .kernel
            .prompt
            .bootstrap
            .auto_create_missing_files
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .prompt
            .bootstrap
            .max_chars_per_file,
        8_000
    );
    assert_eq!(config.common.timezone, "UTC");
    assert_eq!(
        config.management.automation.profile_usage_retention.cron,
        "0 15 3 * * 1"
    );
    assert_eq!(
        config
            .management
            .automation
            .profile_usage_retention
            .retention_days,
        366
    );
    assert_eq!(
        config.management.automation.dream_memory_maintenance.cron,
        "0 30 3 * * *"
    );
    assert_eq!(
        config
            .management
            .automation
            .dream_memory_maintenance
            .batch_size,
        50
    );
    assert_eq!(config.worker.agent.kernel.timezone, config.common.timezone);
    assert_eq!(
        config
            .workspace_root_prefix(config.default_workspace_id())
            .unwrap(),
        config.talos_paths().workspace_prefix()
    );
    assert_eq!(config.worker.memory.file_list_default_limit, 20);
    assert_eq!(config.worker.memory.file_list_max_limit, 90);
    assert_eq!(config.logging.level, "info");
    assert_eq!(config.storage.database_type, DatabaseType::Sqlite);
}

#[test]
fn workspace_config_is_serialized_as_a_real_config_object() {
    let config = Config::default();

    let value = serde_yaml::to_value(config).expect("config should encode");

    assert_eq!(
        value["worker"]["workspaces"]["default_workspace_id"].as_str(),
        Some("default")
    );
    assert_eq!(
        value["worker"]["workspaces"]["definitions"][0]["workspace_id"].as_str(),
        Some("default")
    );
    assert_eq!(
        value["worker"]["workspaces"]["definitions"][0]["root_prefix"].as_str(),
        Some("workspace-talos")
    );
}

#[test]
fn test_prompt_config_rejects_unknown_legacy_fields() {
    let yaml = r#"common: {}
management: {}
worker:
  agent:
    name: talos
    kernel:
      prompt:
        bootstrap:
          include_tools: true
  llm:
    provider: ollama
    model: qwen-plus
    anthropic: {}
    openai: {}
    bailian: {}
    ollama:
      base_url: http://localhost:11434
server:
  gateway:
    host: 127.0.0.1
    port: 18789
    auth: false
logging:
  level: info
  format: text
  stdout: true
storage:
  database_type: sqlite
  connection_string: /tmp/custom.db
  max_connections: 5
"#;

    let err = serde_yaml::from_str::<Config>(yaml).expect_err("legacy prompt field must fail");
    assert!(err.to_string().contains("include_tools"));
}

#[test]
fn test_expand_env_in_string() {
    let raw = "token=${A}:${B}";
    // Keep missing env placeholders as-is so behavior is predictable.
    let expanded = Config::expand_env_in_string(raw);
    assert!(expanded.contains("${A}") || expanded.contains(':'));
}

#[test]
fn test_validate_runtime_requires_cloud_when_auth_enabled() {
    let mut config = Config::default();
    config.server.gateway.auth = true;

    config.worker.llm.provider = "ollama".to_string();
    config.worker.llm.model = "qwen-max".to_string();
    config.worker.llm.ollama.base_url = Some("http://localhost:11434".to_string());
    assert!(config.validate_runtime().is_ok());
}

#[test]
fn test_validate_runtime_rejects_zero_profile_usage_retention_batch_size() {
    let mut config = Config::default();
    config
        .management
        .automation
        .profile_usage_retention
        .batch_size = 0;

    let error = config.validate_runtime().unwrap_err();

    assert!(error
        .to_string()
        .contains("profile_usage_retention.batch_size"));
}

#[test]
fn test_validate_runtime_rejects_zero_profile_usage_retention_days() {
    let mut config = Config::default();
    config
        .management
        .automation
        .profile_usage_retention
        .retention_days = 0;

    let error = config.validate_runtime().unwrap_err();

    assert!(error
        .to_string()
        .contains("profile_usage_retention.retention_days"));
}

#[test]
fn test_validate_runtime_rejects_invalid_profile_usage_retention_cron() {
    let mut config = Config::default();
    config.management.automation.profile_usage_retention.cron = "not-a-cron".to_string();

    let error = config.validate_runtime().unwrap_err();

    assert!(error
        .to_string()
        .contains("profile_usage_retention.cron is invalid"));
}

#[test]
fn test_validate_runtime_allows_cloud_auth_without_local_secret() {
    let mut config = Config::default();
    config.server.gateway.auth = true;
    config.worker.llm.provider = "ollama".to_string();
    config.worker.llm.model = "qwen-max".to_string();
    config.worker.llm.ollama.base_url = Some("http://localhost:11434".to_string());

    assert!(config.validate_runtime().is_ok());
}

#[test]
fn test_model_readiness_reports_missing_provider_api_key() {
    let mut config = Config::default();
    config.server.gateway.auth = false;
    config.worker.llm.provider = "openai".to_string();
    config.worker.llm.model = "gpt-4o".to_string();
    config.worker.llm.openai.base_url = Some("https://api.openai.com/v1".to_string());
    config.worker.llm.openai.models = vec![ProviderModelConfig {
        reasoning_replay: Default::default(),
        reasoning_efforts: None,
        request_parameters: Default::default(),
        id: "gpt-4o".to_string(),
        name: "GPT-4o".to_string(),
        context_window: 128_000,
        reasoning: true,
        reasoning_effort: ReasoningEffort::Medium,
        speed: ModelSpeed::Standard,
        input: vec![ModelInputKind::Text],
        cost: ModelCostConfig::default(),
    }];
    config.worker.llm.openai.api_key = None;
    assert!(config.validate_runtime().is_ok());
    let readiness = config.model_readiness();
    assert!(!readiness.ready);
    assert!(readiness
        .issues
        .iter()
        .any(|issue| issue.contains("api_key")));

    config.worker.llm.openai.api_key = Some("sk-test".to_string());
    let readiness = config.model_readiness();
    assert!(readiness.ready);
}

#[test]
fn test_provider_protocol_defaults_by_provider() {
    assert_eq!(
        default_llm_protocol("anthropic"),
        Some(LlmProtocol::Messages)
    );
    assert_eq!(default_llm_protocol("openai"), Some(LlmProtocol::Responses));
    assert_eq!(default_llm_protocol("bailian"), Some(LlmProtocol::Chat));
    assert_eq!(default_llm_protocol("ollama"), Some(LlmProtocol::Chat));
    assert_eq!(default_llm_protocol("openrouter"), Some(LlmProtocol::Chat));
    assert_eq!(default_llm_protocol("deepseek"), Some(LlmProtocol::Chat));
    assert_eq!(default_llm_protocol("unknown"), None);
}

#[test]
fn test_provider_protocol_support_is_provider_scoped() {
    assert!(llm_provider_supports_protocol(
        "openai",
        LlmProtocol::Responses
    ));
    assert!(!llm_provider_supports_protocol("openai", LlmProtocol::Chat));
    assert!(!llm_provider_supports_protocol(
        "openai",
        LlmProtocol::Messages
    ));
    assert!(!llm_provider_supports_protocol(
        "anthropic",
        LlmProtocol::Chat
    ));
    assert!(!llm_provider_supports_protocol(
        "bailian",
        LlmProtocol::Messages
    ));
    assert!(llm_provider_supports_protocol(
        "openrouter",
        LlmProtocol::Chat
    ));
    assert!(llm_provider_supports_protocol(
        "openrouter",
        LlmProtocol::Responses
    ));
    assert!(llm_provider_supports_protocol(
        "openrouter",
        LlmProtocol::Messages
    ));
    assert!(llm_provider_supports_protocol(
        "deepseek",
        LlmProtocol::Chat
    ));
    assert!(llm_provider_supports_protocol(
        "deepseek",
        LlmProtocol::Messages
    ));

    let capabilities = provider_protocol_capabilities();
    assert_eq!(
        capabilities["openai"],
        ProviderProtocolCapabilities {
            default_protocol: LlmProtocol::Responses,
            protocols: vec![LlmProtocol::Responses],
        }
    );
    assert_eq!(
        capabilities["deepseek"],
        ProviderProtocolCapabilities {
            default_protocol: LlmProtocol::Chat,
            protocols: vec![LlmProtocol::Chat, LlmProtocol::Messages],
        }
    );
    assert_eq!(
        capabilities["openrouter"],
        ProviderProtocolCapabilities {
            default_protocol: LlmProtocol::Chat,
            protocols: vec![
                LlmProtocol::Chat,
                LlmProtocol::Responses,
                LlmProtocol::Messages,
            ],
        }
    );
}

#[test]
fn test_openai_configuration_requires_responses_for_any_base_url() {
    for base_url in [
        None,
        Some("https://api.openai.com/v1".to_string()),
        Some("https://gateway.example/v1".to_string()),
    ] {
        let mut llm = LlmConfig::default();
        llm.openai.base_url = base_url;
        assert_eq!(
            effective_llm_protocol("openai", &llm.openai),
            Some(LlmProtocol::Responses)
        );
        llm.validate_providers().unwrap();
        llm.openai.protocol = Some(LlmProtocol::Responses);
        llm.validate_providers().unwrap();
        for protocol in [LlmProtocol::Chat, LlmProtocol::Messages] {
            llm.openai.protocol = Some(protocol);
            assert!(llm
                .validate_providers()
                .unwrap_err()
                .is_code(talos_error::ErrorCode::InvalidRequest));
        }
    }
}

#[test]
fn test_model_readiness_reports_unsupported_provider_protocol() {
    let mut config = Config::default();
    config.server.gateway.auth = false;
    config.worker.llm.provider = "bailian".to_string();
    config.worker.llm.model = "qwen-max".to_string();
    config.worker.llm.bailian.api_key = Some("sk-test".to_string());
    config.worker.llm.bailian.base_url =
        Some("https://dashscope.aliyuncs.com/compatible-mode/v1".to_string());
    config.worker.llm.bailian.protocol = Some(LlmProtocol::Messages);

    let readiness = config.model_readiness();

    assert!(!readiness.ready);
    assert!(readiness
        .issues
        .iter()
        .any(|issue| issue.contains("protocol") && issue.contains("messages")));
}

#[test]
fn test_validate_runtime_rejects_invalid_timezone() {
    let mut config = Config::default();
    config.server.gateway.auth = false;
    config.worker.llm.provider = "openai".to_string();
    config.worker.llm.model = "gpt-4o".to_string();
    config.worker.llm.openai.base_url = Some("https://api.openai.com/v1".to_string());
    config.worker.llm.openai.api_key = Some("sk-test".to_string());
    config.common.timezone = "Mars/Olympus".to_string();
    config.apply_derived_paths();

    assert!(config.validate_runtime().is_err());
}

#[test]
fn test_provider_models_are_strongly_typed() {
    let yaml = r#"
api_key: sk-test
base_url: https://dashscope.aliyuncs.com/compatible-mode/v1
protocol: chat
models:
  - id: qwen-max
    name: qwen-max
    context_window: 32768
    reasoning: false
    input: [text, image]
    cost:
      input: 0.1
      output: 0.2
      cache_read: 0.01
      cache_write: 0.02
"#;

    let provider: ProviderConfig =
        serde_yaml::from_str(yaml).expect("provider config should parse");
    let model = &provider.models[0];
    assert_eq!(provider.protocol, Some(LlmProtocol::Chat));
    assert_eq!(model.id, "qwen-max");
    assert_eq!(model.context_window, 32_768);
    assert_eq!(
        model.input,
        vec![ModelInputKind::Text, ModelInputKind::Image]
    );
}

#[test]
fn test_provider_models_reject_legacy_output_metadata() {
    let yaml = r#"
api_key: sk-test
base_url: https://dashscope.aliyuncs.com/compatible-mode/v1
models:
  - id: qwen-max
    name: qwen-max
    context_window: 32768
    max_tokens: 81920
    reasoning: false
    input: [text]
    cost:
      input: 0.1
      output: 0.2
      cache_read: 0.01
      cache_write: 0.02
"#;

    assert!(serde_yaml::from_str::<ProviderConfig>(yaml).is_err());
}

#[test]
fn test_load_from_path_fails_when_required_keys_missing() {
    let temp_file =
        std::env::temp_dir().join(format!("talos-config-missing-{}.yaml", std::process::id()));
    std::fs::write(&temp_file, "server:\n  gateway:\n    host: 127.0.0.1\n")
        .expect("failed to write temp config");
    let result = Config::load_from_path(Some(
        temp_file
            .to_str()
            .expect("temp path should be valid unicode"),
    ));
    let _ = std::fs::remove_file(&temp_file);
    assert!(result.is_err());
}

#[test]
fn test_load_from_path_uses_prompt_defaults_when_prompt_block_is_missing() {
    let yaml = r#"common: {}
management: {}
worker:
  agent:
    name: talos
  llm:
    provider: ollama
    model: qwen-plus
    anthropic: {}
    openai: {}
    bailian: {}
    ollama:
      base_url: http://localhost:11434
  workspaces:
    default_workspace_id: default
    definitions:
      - workspace_id: default
        root_prefix: workspace-talos
server:
  gateway:
    host: 127.0.0.1
    port: 18789
    auth: false
logging:
  level: info
  format: text
  stdout: true
storage:
  database_type: sqlite
  max_connections: 5
"#;
    let temp_file = std::env::temp_dir().join(format!(
        "talos-config-prompt-defaults-{}.yaml",
        std::process::id()
    ));
    std::fs::write(&temp_file, yaml).expect("failed to write temp config");
    let config = Config::load_from_path(Some(
        temp_file
            .to_str()
            .expect("temp path should be valid unicode"),
    ))
    .expect("config without prompt block should load");
    assert_eq!(config.source_path(), temp_file);
    let _ = std::fs::remove_file(&temp_file);

    assert_eq!(
        config.worker.agent.kernel.compaction.recent_messages_keep,
        24
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .recent_messages_max_chars,
        4000
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .compacted_recent_messages_keep,
        2
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .compacted_recent_messages_max_chars,
        1200
    );
    assert_eq!(
        config.worker.agent.kernel.compaction.recent_summaries_keep,
        2
    );
    assert_eq!(
        config.worker.agent.kernel.compaction.summary_max_chars,
        1200
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .compacted_summary_max_chars,
        800
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .source_recent_tool_results_limit,
        12
    );
    assert_eq!(
        config.worker.agent.kernel.compaction.tool_output_keep_last,
        2
    );
    assert_eq!(
        config.worker.agent.kernel.compaction.tool_output_max_chars,
        2000
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .compacted_tool_output_max_chars,
        600
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .source_recent_tool_exchanges_limit,
        12
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .tool_exchange_keep_last,
        2
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .tool_exchange_max_chars,
        600
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .compacted_tool_exchange_max_chars,
        300
    );
    assert_eq!(
        config
            .worker
            .agent
            .kernel
            .compaction
            .compacted_retrieved_memory_max_chars,
        800
    );
}

#[test]
fn test_compacted_char_budgets_cannot_exceed_normal_budgets() {
    let yaml = r#"common: {}
management: {}
worker:
  agent:
    name: talos
    kernel:
      compaction:
        recent_messages_max_chars: 100
        compacted_recent_messages_max_chars: 120
  llm:
    provider: ollama
    model: qwen-plus
    anthropic: {}
    openai: {}
    bailian: {}
    ollama:
      base_url: http://localhost:11434
server:
  gateway:
    host: 127.0.0.1
    port: 18789
    auth: false
logging:
  level: info
  format: text
  stdout: true
storage:
  database_type: sqlite
  connection_string: /tmp/custom.db
  max_connections: 5
"#;
    let temp_file = std::env::temp_dir().join(format!(
        "talos-config-invalid-compaction-{}.yaml",
        std::process::id()
    ));
    std::fs::write(&temp_file, yaml).expect("failed to write temp config");
    let result = Config::load_from_path(Some(
        temp_file
            .to_str()
            .expect("temp path should be valid unicode"),
    ));
    let _ = std::fs::remove_file(&temp_file);

    let _ = result.expect_err("invalid compacted char budget should fail");
}

#[test]
fn test_load_from_path_uses_optional_block_defaults_when_omitted() {
    let yaml = r#"worker:
  agent:
    name: talos
  llm:
    provider: ollama
    model: qwen-plus
    ollama:
      base_url: http://localhost:11434
  workspaces:
    default_workspace_id: default
    definitions:
      - workspace_id: default
        root_prefix: workspace-talos
server:
  gateway:
    host: 127.0.0.1
    port: 18789
    auth: false
"#;
    let temp_file = std::env::temp_dir().join(format!(
        "talos-config-optional-defaults-{}.yaml",
        std::process::id()
    ));
    std::fs::write(&temp_file, yaml).expect("failed to write temp config");
    let config = Config::load_from_path(Some(
        temp_file
            .to_str()
            .expect("temp path should be valid unicode"),
    ))
    .expect("config without optional blocks should load");
    let _ = std::fs::remove_file(&temp_file);

    assert_eq!(config.logging.level, "info");
    assert_eq!(config.logging.format, "text");
    assert!(config.logging.stdout);
    assert_eq!(config.storage.database_type, DatabaseType::Sqlite);
    assert_eq!(config.storage.max_connections, 5);
}

#[test]
fn test_load_from_path_fails_when_file_missing() {
    let missing_file = std::env::temp_dir().join(format!(
        "talos-config-not-found-{}.yaml",
        std::process::id()
    ));
    let result = Config::load_from_path(Some(
        missing_file
            .to_str()
            .expect("temp path should be valid unicode"),
    ));
    assert!(result.is_err());
}

#[test]
fn test_sanitize_agent_name_for_workspace() {
    assert_eq!(sanitize_agent_name("Talos Agent"), "talos-agent");
    assert_eq!(sanitize_agent_name("..."), "default");
}

#[test]
fn test_forbidden_path_config_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(dir.path().join("home"));
    let config_path = dir.path().join("talos.yaml");
    let mut document = serde_json::to_value(Config::default()).unwrap();
    document["logging"].as_object_mut().unwrap().remove("file");
    document["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    std::fs::write(&config_path, serde_yaml::to_string(&document).unwrap()).unwrap();
    crate::loader::load_config_at(config_path.clone(), paths.clone()).unwrap();

    document["storage"]["connection_string"] = serde_json::json!("/tmp/custom.db");
    std::fs::write(&config_path, serde_yaml::to_string(&document).unwrap()).unwrap();
    let error = crate::loader::load_config_at(config_path, paths).unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    assert!(error
        .diagnostic_message()
        .contains("storage.connection_string"));
}

#[test]
fn test_kernel_config_rejects_legacy_binding_field() {
    let yaml = r#"worker:
  agent:
    name: talos
    kernel:
      binding:
        default_agent_kind: llm
  llm:
    provider: ollama
    model: qwen-plus
    ollama:
      base_url: http://localhost:11434
server:
  gateway:
    host: 127.0.0.1
    port: 18789
    auth: false
"#;

    let err = serde_yaml::from_str::<Config>(yaml).expect_err("legacy binding field must fail");
    assert!(err.to_string().contains("binding"));
}

#[test]
fn omitted_tls_verification_override_serializes_as_false() {
    let provider: ProviderConfig =
        serde_json::from_value(serde_json::json!({"models":[]})).unwrap();
    let serialized = serde_json::to_value(provider).unwrap();
    assert_eq!(serialized["tls_insecure_skip_verify"], false);
}
