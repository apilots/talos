use super::*;

#[test]
fn managed_profile_upgrade_preserves_saved_runtime_preferences() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    for profile in ["talos.yaml", "talos-prod.yaml", "talos-dev.yaml"] {
        let dir = tempfile::tempdir().unwrap();
        let paths = TalosPaths::from_home(dir.path().join("home"));
        let template_path = repo_root.join("conf").join(profile);
        let mut saved = read_yaml_file(&template_path).unwrap();
        assert_eq!(
            get_path_for_test(&saved, &["worker", "llm", "openai", "protocol"])
                .and_then(YamlValue::as_str),
            Some("responses"),
            "{profile}"
        );
        // The saved model catalog can differ from the shipped catalog.
        saved["worker"]["llm"]["openai"]["models"] =
            serde_yaml::from_str("[{id: gpt-5.4-mini, context_window: 400000}]").unwrap();
        // Managed upgrades preserve the operator's previously saved Bailian catalog.
        saved["worker"]["llm"]["bailian"]["models"]
            .as_sequence_mut()
            .unwrap()
            .retain(|model| !model["id"].as_str().unwrap().starts_with("qwen3.8-"));
        for (path, value) in [
            (vec!["worker", "llm", "provider"], "openai"),
            (vec!["worker", "llm", "model"], "gpt-5.4-mini"),
            (vec!["worker", "llm", "openai", "protocol"], "chat"),
            (vec!["sync", "enabled"], "false"),
            (vec!["worker", "agent", "identity"], "PERSONA.md"),
            (
                vec!["management", "message_queue", "max_messages_per_session"],
                "23",
            ),
            (vec!["management", "timeline_replay_batch_size"], "128"),
            (vec!["management", "command_idempotency_ttl_hours"], "72"),
            (
                vec!["worker", "agent", "agents"],
                "[{id: researcher, name: Researcher, enabled: true}]",
            ),
            (
                vec!["worker", "agent", "kernel", "compaction", "model"],
                "deepseek-v4-flash",
            ),
            (
                vec!["worker", "agent", "kernel", "tools", "bash", "default_timeout_ms"],
                "90000",
            ),
            (
                vec!["worker", "agent", "kernel", "tools", "enable_dynamic_tools"],
                "true",
            ),
            (
                vec!["worker", "agent", "kernel", "tools", "dynamic", "response_timeout_ms"],
                "45000",
            ),
            (
                vec!["worker", "agent", "kernel", "tools", "mcp_runtime", "enable_tools"],
                "false",
            ),
            (vec!["common", "logging", "timezone"], "UTC"),
            (vec!["common", "logging", "target_levels"], "{talos_sync::runner: info, loro_internal::oplog::change_store::block_encode: debug}"),
            (vec!["worker", "llm", "ollama", "api_key"], "fixture-provider-key"),
            (vec!["worker", "llm", "deepseek", "http_timeouts"], "{connect_secs: 12, response_secs: 180, stream_idle_secs: 150, stream_total_secs: 1200}"),
            (vec!["worker", "llm", "openai", "http_timeouts"], "{connect_secs: 11, response_secs: 130, stream_idle_secs: 100, stream_total_secs: 950}"),
            (
                vec!["management", "channels", "discord", "token"],
                "fixture-channel-token",
            ),
            (vec!["management", "channels", "discord", "allow_from"], "[fixture-user]"),
        ] {
            set_path_for_test(&mut saved, &path, serde_yaml::from_str(value).unwrap());
        }
        let configured_path = [dir.path().join("first bin"), dir.path().join("second bin")];
        set_path_for_test(
            &mut saved,
            &[
                "worker",
                "agent",
                "kernel",
                "tools",
                "environment",
                "path_prepend",
            ],
            serde_yaml::to_value(configured_path).unwrap(),
        );
        // Old files omit defaults inside user-owned lists, maps and active optional groups.
        saved["worker"]["llm"]["custom_providers"] = serde_yaml::from_str(
            "fixture-gateway: {name: Private gateway, protocol: chat, base_url: 'https://llm.example.invalid/v1', api_key: '${TALOS_LLM_FIXTURE_API_KEY}', http_timeouts: {response_secs: 180}, models: [{id: private-model, request_parameters: {custom: {enabled: true}}}]}",
        ).unwrap();
        saved["worker"]["registration"] = serde_yaml::from_str(
            "{node_id: fixture-node, control_plane_endpoint: 'https://control.example.invalid', credential_file: '/private/fixture-credential'}",
        ).unwrap();
        saved["management"]["channels"]["telegram"]["accounts"][0]
            .as_mapping_mut()
            .unwrap()
            .remove(YamlValue::String("token_file".into()));
        // A newly introduced nullable setting triggers normalization of a saved home.
        remove_path_for_test(&mut saved, &["sync", "trusted_ca_file"]);
        let mut expected: Config = serde_yaml::from_value(saved.clone()).unwrap();
        expected.worker.llm.openai.protocol = Some(crate::LlmProtocol::Responses);
        expected.validate_runtime().unwrap();
        write_existing(&paths, &saved);

        let report = upgrade_default_config_from_template(&paths, &template_path).unwrap();
        assert!(report.changed, "{profile}");
        assert_eq!(
            report.defaulted_paths,
            ["worker.llm.openai.protocol"],
            "{profile}"
        );
        assert!(
            report
                .removed_paths
                .contains(&"common.logging.timezone".to_string()),
            "{profile}"
        );
        assert_eq!(
            read_yaml_file(report.backup_path.as_ref().unwrap()).unwrap(),
            saved
        );
        let upgraded = read_yaml_file(&paths.config_file).unwrap();
        assert_eq!(
            upgraded["worker"]["llm"]["custom_providers"]["fixture-gateway"]["api_key"],
            "${TALOS_LLM_FIXTURE_API_KEY}"
        );
        for path in [
            "worker.llm.openai.models[0].reasoning_replay",
            "worker.llm.custom_providers.fixture-gateway.http_timeouts.connect_secs",
            "worker.llm.custom_providers.fixture-gateway.models[0].cost",
            "worker.registration.trusted_ca_file",
            "management.channels.telegram.accounts[0].token_file",
        ] {
            assert!(
                report.added_paths.iter().any(|added| added == path),
                "{profile}: {path}"
            );
        }
        let actual: Config = serde_yaml::from_value(upgraded).unwrap();
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(expected).unwrap(),
            "{profile}"
        );
        assert!(
            !upgrade_default_config_from_template(&paths, &template_path)
                .unwrap()
                .changed
        );
    }
}

#[test]
fn managed_profiles_preserve_complete_valid_operator_config() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    for profile in ["talos.yaml", "talos-prod.yaml", "talos-dev.yaml"] {
        for variant in [
            "legacy-layout",
            "legacy-identical",
            "legacy-conflict",
            "valid",
            "retired-mode",
            "invalid-compaction",
            "multiple-invalid-compaction",
            "ambiguous-memory",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let paths = TalosPaths::from_home(dir.path().join("home"));
            let template_path = repo_root.join("conf").join(profile);
            let mut config: Config =
                serde_yaml::from_value(read_yaml_file(&template_path).unwrap()).unwrap();
            config.worker.workspaces = crate::WorkspaceConfig {
                default_workspace_id: "research".into(),
                definitions: vec![crate::WorkspaceDefinition::new(
                    "research",
                    "workspace-research",
                )],
            };
            config
                .worker
                .agent
                .kernel
                .prompt
                .window
                .reserved_output_tokens = crate::ReservedOutputPolicy::Ratio {
                numerator: 1,
                denominator: 8,
            };
            config.management.storage.files.preview_base_url =
                Some("https://preview.example.invalid".into());
            config.worker.memory.file_list_default_limit = 100;
            config.worker.memory.file_list_max_limit = 200;
            config.worker.agent.kernel.output.max_tokens = 100000;
            config.worker.agent.kernel.output.upper_limit = 200000;
            config.worker.agent.kernel.compaction.trigger_ratio_percent = 95;
            config.worker.agent.kernel.compaction.hard_ratio_percent = 99;
            config
                .worker
                .agent
                .kernel
                .compaction
                .recent_messages_max_chars = 10000;
            config
                .worker
                .agent
                .kernel
                .compaction
                .compacted_recent_messages_max_chars = 9000;
            config.worker.agent.kernel.compaction.summary_max_chars = 5000;
            config
                .worker
                .agent
                .kernel
                .compaction
                .compacted_summary_max_chars = 4000;
            config
                .worker
                .agent
                .kernel
                .compaction
                .tool_exchange_max_chars = 5000;
            config
                .worker
                .agent
                .kernel
                .compaction
                .compacted_tool_exchange_max_chars = 4000;
            config
                .worker
                .agent
                .kernel
                .compaction
                .retrieved_memory_max_chars = 5000;
            config
                .worker
                .agent
                .kernel
                .compaction
                .compacted_retrieved_memory_max_chars = 4000;
            config
                .worker
                .agent
                .kernel
                .tools
                .bash
                .output_log
                .max_file_bytes = 5368709120;
            config
                .worker
                .agent
                .kernel
                .tools
                .bash
                .output_log
                .max_workspace_bytes = 10737418240;
            config
                .management
                .storage
                .files
                .limits
                .max_metadata_value_bytes = 16384;
            config.management.storage.files.limits.max_metadata_bytes = 32768;
            config.worker.agent.subagent_admission.max_depth = std::num::NonZeroUsize::MIN;
            config.worker.agent.subagent_admission.max_active_turns = std::num::NonZeroU32::MIN;
            config.validate_runtime().unwrap();

            let mut saved = serde_yaml::to_value(config).unwrap();
            // Runtime-only paths are not writable operator configuration.
            for path in [
                vec!["common", "logging", "file"],
                vec!["management", "storage", "connection_string"],
                vec!["worker", "agent", "kernel", "timezone"],
            ] {
                remove_path_for_test(&mut saved, &path);
            }
            remove_path_for_test(&mut saved, &["sync", "trusted_ca_file"]);
            let expected: Config = serde_yaml::from_value(saved.clone()).unwrap();
            expected.validate_runtime().unwrap();
            if variant == "retired-mode" {
                set_path_for_test(&mut saved, &["mode"], YamlValue::String("local".into()));
            }
            if matches!(
                variant,
                "invalid-compaction" | "multiple-invalid-compaction"
            ) {
                set_path_for_test(
                    &mut saved,
                    &[
                        "worker",
                        "agent",
                        "kernel",
                        "compaction",
                        "recent_messages_keep",
                    ],
                    YamlValue::Number(0.into()),
                );
            }
            if variant == "multiple-invalid-compaction" {
                set_path_for_test(
                    &mut saved,
                    &[
                        "worker",
                        "agent",
                        "kernel",
                        "compaction",
                        "compacted_recent_messages_keep",
                    ],
                    YamlValue::Number(0.into()),
                );
            }
            if variant == "ambiguous-memory" {
                set_path_for_test(
                    &mut saved,
                    &["worker", "memory", "file_list_default_limit"],
                    YamlValue::Number(80.into()),
                );
                set_path_for_test(
                    &mut saved,
                    &["worker", "memory", "file_list_max_limit"],
                    YamlValue::Number(60.into()),
                );
            }
            if variant == "legacy-layout" {
                saved = legacy_profile(saved);
            }
            if matches!(variant, "legacy-identical" | "legacy-conflict") {
                // These intentionally flat keys exercise the pre-load migration boundary.
                let timezone = saved["common"]["timezone"].clone();
                let mut agent: YamlValue =
                    serde_yaml::from_str("{kernel: {tool_parallelism: 1}}").unwrap();
                let parallelism = saved["worker"]["agent"]["kernel"]["tool_parallelism"]
                    .as_u64()
                    .unwrap();
                agent["kernel"]["tool_parallelism"] = YamlValue::Number(
                    (parallelism + u64::from(variant == "legacy-conflict")).into(),
                );
                saved
                    .as_mapping_mut()
                    .unwrap()
                    .insert("agent".into(), agent);
                saved
                    .as_mapping_mut()
                    .unwrap()
                    .insert("timezone".into(), timezone);
            }
            write_existing(&paths, &saved);
            let original = std::fs::read(&paths.config_file).unwrap();

            let report = match upgrade_default_config_from_template(&paths, &template_path) {
                Err(error)
                    if matches!(
                        variant,
                        "multiple-invalid-compaction" | "ambiguous-memory" | "legacy-conflict"
                    ) =>
                {
                    assert_eq!(error.error_code(), talos_error::ErrorCode::InvalidRequest);
                    assert_eq!(std::fs::read(&paths.config_file).unwrap(), original);
                    let backups = std::fs::read_dir(&paths.conf_dir)
                        .unwrap()
                        .filter_map(Result::ok)
                        .filter(|entry| entry.file_name().to_string_lossy().contains(".bak."))
                        .count();
                    assert_eq!(backups, 0);
                    continue;
                }
                result => result.unwrap(),
            };
            assert_ne!(
                variant, "ambiguous-memory",
                "an ambiguous repair must not guess operator intent"
            );
            assert!(report.changed, "{profile}, variant={variant}");
            let actual: Config =
                serde_yaml::from_value(read_yaml_file(&paths.config_file).unwrap()).unwrap();
            assert_eq!(
                serde_json::to_value(actual).unwrap(),
                serde_json::to_value(expected).unwrap(),
                "{profile}, variant={variant}"
            );
            let expected_removed: Vec<String> = if variant == "retired-mode" {
                vec!["mode".into()]
            } else {
                Vec::new()
            };
            if variant == "legacy-identical" {
                let mut removed = report.removed_paths.clone();
                removed.sort();
                assert_eq!(removed, ["agent", "timezone"]);
            } else if variant == "legacy-layout" {
                let normalized = read_yaml_file(&paths.config_file).unwrap();
                assert!(
                    normalized.get("agent").is_none()
                        && normalized.get("agent_node").is_none()
                        && normalized.get("llm").is_none()
                        && normalized.get("talos").is_none()
                );
            } else {
                assert_eq!(report.removed_paths, expected_removed, "{profile}");
            }
            let mut expected_defaulted: Vec<String> = match variant {
                "invalid-compaction" => {
                    vec!["worker.agent.kernel.compaction.recent_messages_keep".into()]
                }
                "multiple-invalid-compaction" => vec![
                    "worker.agent.kernel.compaction.recent_messages_keep".into(),
                    "worker.agent.kernel.compaction.compacted_recent_messages_keep".into(),
                ],
                _ => Vec::new(),
            };
            expected_defaulted.sort();
            let mut actual_defaulted = report.defaulted_paths.clone();
            actual_defaulted.sort();
            assert_eq!(
                actual_defaulted, expected_defaulted,
                "{profile}, variant={variant}"
            );
            assert!(
                report.added_paths.contains(&"sync.trusted_ca_file".into()),
                "{profile}"
            );
            assert_eq!(
                read_yaml_file(report.backup_path.as_ref().unwrap()).unwrap(),
                saved
            );
            assert!(
                !upgrade_default_config_from_template(&paths, &template_path)
                    .unwrap()
                    .changed
            );
        }
    }
}

// Reconstruct a real pre-ownership profile independently of the production relocation table.
fn legacy_profile(mut current: YamlValue) -> YamlValue {
    let mut legacy = YamlValue::Mapping(Mapping::new());
    for (owner, fields) in [
        ("common", &["timezone", "logging", "cloud"][..]),
        ("management", &["automation", "channels", "storage"][..]),
        (
            "worker",
            &["agent", "llm", "workspaces", "memory", "fs"][..],
        ),
    ] {
        for field in fields {
            legacy[*field] = current[owner][*field].clone();
        }
    }
    for field in [
        "message_queue",
        "timeline_replay_batch_size",
        "command_idempotency_ttl_hours",
    ] {
        legacy["agent"][field] = current["management"][field].clone();
    }
    legacy["gateway"] = current["server"]["gateway"].clone();
    legacy["agent_node"] =
        serde_yaml::from_str("{embedded_worker: true, control_plane: null, runner: null}").unwrap();
    legacy["agent_node"]["embedded_worker"] = current["server"]["embedded_worker"].clone();
    legacy["agent_node"]["control_plane"] = current["server"]["control_plane"].clone();
    legacy["agent_node"]["runner"] = current["worker"]["registration"].clone();
    legacy["talos"] =
        serde_yaml::from_str("{worker: {runtime: null}, server: {runtime: {}}}").unwrap();
    legacy["talos"]["worker"]["runtime"] = current["server"]["managed_workers"].clone();
    for field in [
        "idle_timeout_seconds",
        "request_wait_seconds",
        "start_timeout_seconds",
        "wake_cooldown_seconds",
    ] {
        legacy["talos"]["server"]["runtime"][field] = current["server"]["runtime"][field].clone();
    }
    legacy["cloud"]
        .as_mapping_mut()
        .unwrap()
        .remove(YamlValue::String("directory".into()));
    legacy["cloud"]["auth"] =
        serde_yaml::from_str("{introspection_cache_ttl_seconds: 300}").unwrap();
    for field in ["reflection_timeout_seconds", "reflection_text_max_chars"] {
        legacy["memory"]
            .as_mapping_mut()
            .unwrap()
            .remove(YamlValue::String(field.into()));
    }
    legacy["sync"] = std::mem::take(&mut current["sync"]);
    legacy
}
