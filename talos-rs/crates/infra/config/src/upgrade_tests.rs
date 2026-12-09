use super::*;
fn write_template(root: &Path) -> PathBuf {
    let template_path = root.join("talos.yaml.template");
    let template =
        serde_yaml::to_string(&template_yaml()).expect("default config should serialize");
    std::fs::write(&template_path, template).expect("template should be written");
    template_path
}

fn write_existing(paths: &TalosPaths, value: &YamlValue) {
    std::fs::create_dir_all(&paths.conf_dir).expect("config directory should be created");
    let yaml = serde_yaml::to_string(value).expect("yaml should serialize");
    std::fs::write(&paths.config_file, yaml).expect("existing config should be written");
}

fn default_yaml() -> YamlValue {
    template_yaml()
}

#[test]
fn upgrade_removes_retired_config_without_changing_worker_identity() {
    for (transport, central) in [("outbound", false), ("direct", false), ("direct", true)] {
        let dir = tempfile::tempdir().unwrap();
        let paths = TalosPaths::from_home(dir.path().join(".talos"));
        let template_path = write_template(dir.path());
        let mut old = template_yaml();
        set_path_for_test(&mut old, &["gateway", "auth"], YamlValue::Bool(true));
        set_path_for_test(&mut old, &["mode"], YamlValue::String("cloud".into()));
        set_path_for_test(
            &mut old,
            &["desktop"],
            serde_yaml::from_str("connection_mode: local\nenrollment_pending: true\n").unwrap(),
        );
        let mut runner: YamlValue = serde_yaml::from_str("node_id: a03f484f-dfb3-4bf8-8796-35c6ce239d31\ncontrol_plane_endpoint: https://agent.example\ncredential_file: /private/node.credential\ntransport: outbound\ntrusted_ca_file: /private/ca.crt\n").unwrap();
        let credential = paths.conf_dir.join("node.credential");
        set_path_for_test(
            &mut runner,
            &["credential_file"],
            serde_yaml::to_value(&credential).unwrap(),
        );
        set_path_for_test(&mut old, &["agent_node", "runner"], runner.clone());
        set_path_for_test(
            &mut old,
            &["agent_node", "worker_rpc"],
            serde_yaml::from_str("bind_address: 0.0.0.0:18801\ntls: null\n").unwrap(),
        );
        if transport == "direct" {
            set_path_for_test(
                &mut runner,
                &["transport"],
                YamlValue::String("direct".into()),
            );
            set_path_for_test(&mut old, &["agent_node", "runner"], runner.clone());
            let tls: YamlValue = serde_yaml::from_str(
                "certificate_file: /private/worker.crt\nprivate_key_file: /private/worker.key\n",
            )
            .unwrap();
            set_path_for_test(&mut old, &["agent_node", "worker_rpc", "tls"], tls);
        }
        if central {
            let control: YamlValue = serde_yaml::from_str("bind_address: 127.0.0.1:18800\ntls_certificate_file: /private/server.crt\ntls_private_key_file: /private/server.key\n").unwrap();
            set_path_for_test(&mut old, &["agent_node", "control_plane"], control);
            set_path_for_test(
                &mut old,
                &["agent_node", "worker_rpc", "tls"],
                YamlValue::Null,
            );
        }
        // Remove retired fields before validating the current schema.
        let mut current = old.clone();
        remove_path_for_test(&mut current, &["mode"]);
        remove_path_for_test(&mut current, &["desktop"]);
        remove_path_for_test(&mut current, &["agent_node", "worker_rpc"]);
        let expected_nodes = get_path_for_test(&current, &["agent_node"])
            .unwrap()
            .clone();
        validate_config_value(&current, &RuntimeEnv::default()).unwrap();
        if central {
            set_path_for_test(
                &mut old,
                &["agent_node", "control_plane", "trusted_node_ca_file"],
                YamlValue::String("/private/retired-worker-ca.crt".into()),
            );
        }
        write_existing(&paths, &old);
        std::fs::write(&credential, "existing-registration-credential").unwrap();

        let report = upgrade_default_config_from_template(&paths, &template_path).unwrap();
        let mut removed = report.removed_paths.clone();
        removed.sort();
        let mut expected_removed = vec!["agent_node.worker_rpc", "desktop", "mode"];
        if central {
            expected_removed.insert(0, "agent_node.control_plane.trusted_node_ca_file");
        }
        assert_eq!(removed, expected_removed);
        assert_eq!(
            read_yaml_file(report.backup_path.as_ref().unwrap()).unwrap(),
            old
        );
        let normalized = read_yaml_file(&paths.config_file).unwrap();
        assert_eq!(
            get_path_for_test(&normalized, &["agent_node"]),
            Some(&expected_nodes)
        );
        assert_eq!(normalized, current);
        assert!(!paths.talos_home.join(".worker-state.json").exists());
        assert!(!paths.talos_home.join(".worker-state.lock").exists());
        assert_eq!(
            std::fs::read_to_string(credential).unwrap(),
            "existing-registration-credential"
        );
        assert!(
            !upgrade_default_config_from_template(&paths, &template_path)
                .unwrap()
                .changed
        );
    }
}

#[test]
fn packaged_worker_transport_default_upgrades_existing_identity() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let docker_defaults = read_yaml_file(&repo.join("build/worker/runner.yaml")).unwrap();
    for docker in [false, true] {
        for saved_transport in [None, Some("null"), Some("outbound"), Some("direct")] {
            let dir = tempfile::tempdir().unwrap();
            let paths = TalosPaths::from_home(dir.path().join("home"));
            let mut template = template_yaml();
            if docker {
                set_path_for_test(
                    &mut template,
                    &["agent_node", "runner"],
                    docker_defaults["runner"].clone(),
                );
            }
            let template_path = dir.path().join("template.yaml");
            std::fs::write(&template_path, serde_yaml::to_string(&template).unwrap()).unwrap();
            if docker && saved_transport.is_none() {
                write_existing(&paths, &template_yaml());
                upgrade_default_config_from_template(&paths, &template_path).unwrap();
                let unconfigured = read_yaml_file(&paths.config_file).unwrap();
                assert_eq!(
                    get_path_for_test(&unconfigured, &["agent_node", "runner"]),
                    Some(&YamlValue::Null)
                );
            }
            let mut original = template_yaml();
            let mut runner: YamlValue = serde_yaml::from_str("node_id: a03f484f-dfb3-4bf8-8796-35c6ce239d31\ncontrol_plane_endpoint: https://private-server.example\ncredential_file: /private/worker.credential\ntrusted_ca_file: /private/server-ca.crt\n").unwrap();
            if let Some(transport) = saved_transport {
                set_path_for_test(
                    &mut runner,
                    &["transport"],
                    serde_yaml::from_str(transport).unwrap(),
                );
            }
            set_path_for_test(&mut original, &["agent_node", "runner"], runner.clone());
            write_existing(&paths, &original);
            let report = upgrade_default_config_from_template(&paths, &template_path).unwrap();
            let normalized = read_yaml_file(&paths.config_file).unwrap();
            let mut expected = runner;
            if docker && matches!(saved_transport, None | Some("null")) {
                set_path_for_test(
                    &mut expected,
                    &["transport"],
                    YamlValue::String("direct".into()),
                );
            }
            assert_eq!(
                get_path_for_test(&normalized, &["agent_node", "runner"]),
                Some(&expected)
            );
            let config: Config = serde_yaml::from_value(normalized).unwrap();
            let expected_transport = if saved_transport == Some("direct")
                || (docker && matches!(saved_transport, None | Some("null")))
            {
                crate::AgentNodeTransport::Direct
            } else {
                crate::AgentNodeTransport::Outbound
            };
            assert_eq!(
                config.agent_node.runner.unwrap().transport(),
                expected_transport
            );
            if report.changed {
                assert_eq!(
                    read_yaml_file(report.backup_path.as_ref().unwrap()).unwrap(),
                    original
                );
            }
            assert!(
                !upgrade_default_config_from_template(&paths, &template_path)
                    .unwrap()
                    .changed
            );
        }
    }
}

#[test]
fn managed_upgrade_adds_default_path_prepend() {
    let dir = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(dir.path().join("home"));
    let template_path = write_template(dir.path());
    let environment_field = &["agent", "kernel", "tools", "environment"];
    let mut saved = template_yaml();
    remove_path_for_test(&mut saved, environment_field);
    write_existing(&paths, &saved);

    let report = upgrade_default_config_from_template(&paths, &template_path).unwrap();
    assert!(report.changed);
    let normalized = read_yaml_file(&paths.config_file).unwrap();
    let path_prepend_field = &["agent", "kernel", "tools", "environment", "path_prepend"];
    assert_eq!(
        get_path_for_test(&normalized, path_prepend_field),
        Some(&YamlValue::Sequence(Vec::new()))
    );
}

#[test]
fn managed_profile_upgrade_preserves_saved_runtime_preferences() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    for profile in ["talos.yaml", "talos-prod.yaml", "talos-dev.yaml"] {
        let dir = tempfile::tempdir().unwrap();
        let paths = TalosPaths::from_home(dir.path().join("home"));
        let template_path = repo_root.join("conf").join(profile);
        let mut saved = read_yaml_file(&template_path).unwrap();
        assert_eq!(
            get_path_for_test(&saved, &["llm", "openai", "protocol"]).and_then(YamlValue::as_str),
            Some("responses"),
            "{profile}"
        );
        // The saved model catalog can differ from the shipped catalog.
        saved["llm"]["openai"]["models"] =
            serde_yaml::from_str("[{id: gpt-5.4-mini, context_window: 400000}]").unwrap();
        // Managed upgrades preserve the operator's previously saved Bailian catalog.
        saved["llm"]["bailian"]["models"]
            .as_sequence_mut()
            .unwrap()
            .retain(|model| !model["id"].as_str().unwrap().starts_with("qwen3.8-"));
        for (path, value) in [
            (vec!["llm", "provider"], "openai"),
            (vec!["llm", "model"], "gpt-5.4-mini"),
            (vec!["llm", "openai", "protocol"], "chat"),
            (vec!["agent", "identity"], "PERSONA.md"),
            (
                vec!["agent", "message_queue", "max_messages_per_session"],
                "23",
            ),
            (vec!["agent", "timeline_replay_batch_size"], "128"),
            (vec!["agent", "command_idempotency_ttl_hours"], "72"),
            (
                vec!["agent", "agents"],
                "[{id: researcher, name: Researcher, enabled: true}]",
            ),
            (
                vec!["agent", "kernel", "compaction", "model"],
                "deepseek-v4-flash",
            ),
            (
                vec![
                    "agent",
                    "kernel",
                    "tools",
                    "bash",
                    "default_timeout_ms",
                ],
                "90000",
            ),
            (
                vec!["agent", "kernel", "tools", "enable_dynamic_tools"],
                "true",
            ),
            (
                vec!["agent", "kernel", "tools", "dynamic", "response_timeout_ms"],
                "45000",
            ),
            (
                vec!["agent", "kernel", "tools", "mcp_runtime", "enable_tools"],
                "false",
            ),
            (vec!["logging", "timezone"], "UTC"),
            (vec!["logging", "target_levels"], "{fixture::http: info, fixture::worker: debug}"),
            (vec!["llm", "ollama", "api_key"], "fixture-provider-key"),
            (vec!["llm", "deepseek", "http_timeouts"], "{connect_secs: 12, response_secs: 180, stream_idle_secs: 150, stream_total_secs: 1200}"),
            (vec!["llm", "openai", "http_timeouts"], "{connect_secs: 11, response_secs: 130, stream_idle_secs: 100, stream_total_secs: 950}"),
            (
                vec!["channels", "discord", "token"],
                "fixture-channel-token",
            ),
            (vec!["channels", "discord", "allow_from"], "[fixture-user]"),
        ] {
            set_path_for_test(&mut saved, &path, serde_yaml::from_str(value).unwrap());
        }
        let configured_path = [dir.path().join("first bin"), dir.path().join("second bin")];
        set_path_for_test(
            &mut saved,
            &["agent", "kernel", "tools", "environment", "path_prepend"],
            serde_yaml::to_value(configured_path).unwrap(),
        );
        // A newly introduced nullable setting triggers normalization of a saved home.
        remove_path_for_test(&mut saved, &["cloud", "agent_trusted_ca_file"]);
        let mut expected: Config = serde_yaml::from_value(saved.clone()).unwrap();
        expected.llm.openai.protocol = Some(crate::LlmProtocol::Responses);
        expected.validate_runtime().unwrap();
        write_existing(&paths, &saved);

        let report = upgrade_default_config_from_template(&paths, &template_path).unwrap();
        assert!(report.changed, "{profile}");
        assert_eq!(report.defaulted_paths, ["llm.openai.protocol"], "{profile}");
        assert!(
            report
                .removed_paths
                .contains(&"logging.timezone".to_string()),
            "{profile}"
        );
        assert_eq!(
            read_yaml_file(report.backup_path.as_ref().unwrap()).unwrap(),
            saved
        );
        let actual: Config =
            serde_yaml::from_value(read_yaml_file(&paths.config_file).unwrap()).unwrap();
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
            config.logging.upstream_request_id = false;
            config.workspaces = crate::WorkspaceConfig {
                default_workspace_id: "research".into(),
                definitions: vec![crate::WorkspaceDefinition::new(
                    "research",
                    "workspace-research",
                )],
            };
            config.agent.kernel.prompt.window.reserved_output_tokens =
                crate::ReservedOutputPolicy::Ratio {
                    numerator: 1,
                    denominator: 8,
                };
            config.storage.files.preview_base_url = Some("https://preview.example.invalid".into());
            config.memory.file_list_default_limit = 100;
            config.memory.file_list_max_limit = 200;
            config.agent.kernel.output.max_tokens = 100000;
            config.agent.kernel.output.upper_limit = 200000;
            config.agent.kernel.compaction.trigger_ratio_percent = 95;
            config.agent.kernel.compaction.hard_ratio_percent = 99;
            config.agent.kernel.compaction.recent_messages_max_chars = 10000;
            config
                .agent
                .kernel
                .compaction
                .compacted_recent_messages_max_chars = 9000;
            config.agent.kernel.compaction.summary_max_chars = 5000;
            config.agent.kernel.compaction.compacted_summary_max_chars = 4000;
            config.agent.kernel.compaction.tool_exchange_max_chars = 5000;
            config
                .agent
                .kernel
                .compaction
                .compacted_tool_exchange_max_chars = 4000;
            config.agent.kernel.compaction.retrieved_memory_max_chars = 5000;
            config
                .agent
                .kernel
                .compaction
                .compacted_retrieved_memory_max_chars = 4000;
            config.agent.kernel.tools.bash.output_log.max_file_bytes = 5368709120;
            config
                .agent
                .kernel
                .tools
                .bash
                .output_log
                .max_workspace_bytes = 10737418240;
            config.storage.files.limits.max_metadata_value_bytes = 16384;
            config.storage.files.limits.max_metadata_bytes = 32768;
            config.agent.subagent_admission.max_depth = std::num::NonZeroUsize::MIN;
            config.agent.subagent_admission.max_active_turns = std::num::NonZeroU32::MIN;
            config.validate_runtime().unwrap();

            let mut saved = serde_yaml::to_value(config).unwrap();
            // Runtime-only paths are not writable operator configuration.
            for path in [
                vec!["logging", "file"],
                vec!["storage", "connection_string"],
                vec!["agent", "kernel", "timezone"],
            ] {
                remove_path_for_test(&mut saved, &path);
            }
            remove_path_for_test(&mut saved, &["cloud", "agent_trusted_ca_file"]);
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
                    &["agent", "kernel", "compaction", "recent_messages_keep"],
                    YamlValue::Number(0.into()),
                );
            }
            if variant == "multiple-invalid-compaction" {
                set_path_for_test(
                    &mut saved,
                    &[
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
                    &["memory", "file_list_default_limit"],
                    YamlValue::Number(80.into()),
                );
                set_path_for_test(
                    &mut saved,
                    &["memory", "file_list_max_limit"],
                    YamlValue::Number(60.into()),
                );
            }
            write_existing(&paths, &saved);
            let original = std::fs::read(&paths.config_file).unwrap();

            let report = match upgrade_default_config_from_template(&paths, &template_path) {
                Err(error)
                    if matches!(variant, "multiple-invalid-compaction" | "ambiguous-memory") =>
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
            assert_eq!(report.removed_paths, expected_removed, "{profile}");
            let mut expected_defaulted: Vec<String> = match variant {
                "invalid-compaction" => vec!["agent.kernel.compaction.recent_messages_keep".into()],
                "multiple-invalid-compaction" => vec![
                    "agent.kernel.compaction.recent_messages_keep".into(),
                    "agent.kernel.compaction.compacted_recent_messages_keep".into(),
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
                report
                    .added_paths
                    .contains(&"cloud.agent_trusted_ca_file".into()),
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

#[test]
fn upgrade_refuses_to_erase_worker_identity_when_control_endpoint_is_insecure() {
    let dir = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let template_path = write_template(dir.path());
    let mut old = template_yaml();
    set_path_for_test(&mut old, &["mode"], YamlValue::String("local".into()));
    let runner = serde_yaml::from_str("node_id: a03f484f-dfb3-4bf8-8796-35c6ce239d31\ncontrol_plane_endpoint: http://agent.example\ncredential_file: /private/node.credential\ntransport: direct\n").unwrap();
    set_path_for_test(&mut old, &["agent_node", "runner"], runner);
    write_existing(&paths, &old);
    let original = std::fs::read(&paths.config_file).unwrap();

    // Invalid control-plane TLS must require repair without resetting enrollment.
    let error = upgrade_default_config_from_template(&paths, &template_path).unwrap_err();
    assert_eq!(error.error_code(), talos_error::ErrorCode::InvalidRequest);
    assert_eq!(std::fs::read(&paths.config_file).unwrap(), original);
}

fn template_yaml() -> YamlValue {
    let mut value = serde_yaml::to_value(Config::default()).expect("default config should encode");
    remove_path_for_test(&mut value, &["logging", "file"]);
    remove_path_for_test(&mut value, &["storage", "connection_string"]);
    value
}

fn remove_path_for_test(root: &mut YamlValue, path: &[&str]) {
    let mut cursor = root;
    for segment in &path[..path.len() - 1] {
        let key = YamlValue::String((*segment).to_string());
        let YamlValue::Mapping(map) = cursor else {
            return;
        };
        let Some(next) = map.get_mut(&key) else {
            return;
        };
        cursor = next;
    }
    let YamlValue::Mapping(map) = cursor else {
        return;
    };
    map.remove(YamlValue::String(path[path.len() - 1].to_string()));
}

fn set_path_for_test(root: &mut YamlValue, path: &[&str], value: YamlValue) {
    let mut cursor = root;
    for segment in &path[..path.len() - 1] {
        let key = YamlValue::String((*segment).to_string());
        let YamlValue::Mapping(map) = cursor else {
            panic!("path segment should be a mapping: {segment}");
        };
        cursor = map
            .get_mut(&key)
            .unwrap_or_else(|| panic!("path segment should exist: {segment}"));
    }
    let YamlValue::Mapping(map) = cursor else {
        panic!("path parent should be a mapping");
    };
    map.insert(YamlValue::String(path[path.len() - 1].to_string()), value);
}

fn get_path_for_test<'a>(root: &'a YamlValue, path: &[&str]) -> Option<&'a YamlValue> {
    let mut cursor = root;
    for segment in path {
        let YamlValue::Mapping(map) = cursor else {
            return None;
        };
        cursor = map.get(YamlValue::String((*segment).to_string()))?;
    }
    Some(cursor)
}

#[test]
fn upgrade_removes_legacy_keys_and_defaults_invalid_values() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let template_path = write_template(dir.path());
    let mut old = default_yaml();
    set_path_for_test(
        &mut old,
        &["agent", "kernel", "memory"],
        YamlValue::Mapping(Mapping::new()),
    );
    set_path_for_test(
        &mut old,
        &["agent", "kernel", "tools", "web_search", "provider"],
        YamlValue::String("duckduckgo".to_string()),
    );
    set_path_for_test(
        &mut old,
        &["agent", "kernel", "tools", "web_search", "duckduckgo"],
        YamlValue::Mapping(Mapping::new()),
    );
    set_path_for_test(
        &mut old,
        &["llm", "model"],
        YamlValue::String("user-model".to_string()),
    );
    write_existing(&paths, &old);

    let report = upgrade_default_config_from_template(&paths, &template_path)
        .expect("config should upgrade");

    assert!(report.changed);
    assert!(report
        .backup_path
        .as_ref()
        .is_some_and(|path| path.is_file()));
    assert!(report
        .removed_paths
        .iter()
        .any(|path| path == "agent.kernel.memory"));
    assert!(report
        .removed_paths
        .iter()
        .any(|path| path == "agent.kernel.tools.web_search.duckduckgo"));
    assert!(report
        .defaulted_paths
        .iter()
        .any(|path| path == "agent.kernel.tools.web_search.provider"));

    let normalized = read_yaml_file(&paths.config_file).expect("normalized config should read");
    assert!(get_path_for_test(&normalized, &["agent", "kernel", "memory"]).is_none());
    assert_eq!(
        get_path_for_test(
            &normalized,
            &["agent", "kernel", "tools", "web_search", "provider"]
        ),
        Some(&YamlValue::String("firecrawl".to_string()))
    );
    assert_eq!(
        get_path_for_test(&normalized, &["llm", "model"]),
        Some(&YamlValue::String("user-model".to_string()))
    );
    validate_config_value(&normalized, &RuntimeEnv::default())
        .expect("normalized config should strict-load");
}

#[test]
fn upgrade_adds_missing_current_defaults() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let template_path = write_template(dir.path());
    let mut old = default_yaml();
    let YamlValue::Mapping(map) = &mut old else {
        panic!("default config should be a mapping");
    };
    map.remove(YamlValue::String("memory".to_string()));
    map.remove(YamlValue::String("automation".to_string()));
    map.remove(YamlValue::String("workspaces".to_string()));
    write_existing(&paths, &old);

    let report = upgrade_default_config_from_template(&paths, &template_path)
        .expect("config should upgrade");

    assert!(report.changed);
    assert!(report.added_paths.iter().any(|path| path == "memory"));
    assert!(report.added_paths.iter().any(|path| path == "automation"));
    assert!(report.added_paths.iter().any(|path| path == "workspaces"));
    let normalized = read_yaml_file(&paths.config_file).expect("normalized config should read");
    assert!(get_path_for_test(&normalized, &["memory"]).is_some());
    assert!(get_path_for_test(&normalized, &["automation"]).is_some());
    assert!(get_path_for_test(&normalized, &["workspaces"]).is_some());
    validate_config_value(&normalized, &RuntimeEnv::default())
        .expect("normalized config should strict-load");
}

#[test]
fn upgrade_preserves_configured_agent_node_listener() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let template_path = dir.path().join("talos.yaml.template");
    let mut template = template_yaml();
    set_path_for_test(&mut template, &["gateway", "auth"], YamlValue::Bool(true));
    std::fs::write(
        &template_path,
        serde_yaml::to_string(&template).expect("template should encode"),
    )
    .expect("template should be written");
    let mut old = template;
    set_path_for_test(
        &mut old,
        &["agent_node", "control_plane"],
        serde_yaml::from_str(
            r#"
bind_address: 127.0.0.1:18800
tls_certificate_file: /tmp/control.crt
tls_private_key_file: /tmp/control.key
"#,
        )
        .expect("Agent node listener should encode"),
    );
    write_existing(&paths, &old);

    let report = upgrade_default_config_from_template(&paths, &template_path)
        .expect("config should upgrade");

    assert!(!report
        .removed_paths
        .iter()
        .any(|path| path.starts_with("agent_node")));
    let normalized = read_yaml_file(&paths.config_file).expect("normalized config should read");
    assert_eq!(
        get_path_for_test(
            &normalized,
            &["agent_node", "control_plane", "bind_address"]
        ),
        Some(&YamlValue::String("127.0.0.1:18800".to_string()))
    );
    validate_config_value(&normalized, &RuntimeEnv::default())
        .expect("normalized config should strict-load");
}

#[test]
fn refresh_template_copies_source_when_target_is_missing() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let source_path = write_template(dir.path());

    let report = refresh_default_config_template_from_source(&paths, &source_path)
        .expect("template should refresh");

    assert!(report.changed);
    assert_eq!(report.source_path, source_path);
    assert_eq!(report.target_path, paths.config_template_file);
    assert_eq!(
        std::fs::read_to_string(&report.target_path).expect("target template should read"),
        std::fs::read_to_string(&report.source_path).expect("source template should read")
    );
}

#[test]
fn refresh_template_overwrites_stale_target() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let source_path = write_template(dir.path());
    std::fs::create_dir_all(&paths.conf_dir).expect("config directory should be created");
    std::fs::write(&paths.config_template_file, "stale: true\n")
        .expect("stale template should be written");

    let report = refresh_default_config_template_from_source(&paths, &source_path)
        .expect("template should refresh");

    assert!(report.changed);
    assert_eq!(
        std::fs::read_to_string(&paths.config_template_file).expect("target template should read"),
        std::fs::read_to_string(&source_path).expect("source template should read")
    );
}

#[test]
fn refresh_template_reports_unchanged_target() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let source_path = write_template(dir.path());
    refresh_default_config_template_from_source(&paths, &source_path)
        .expect("template should refresh first time");

    let report = refresh_default_config_template_from_source(&paths, &source_path)
        .expect("template should refresh second time");

    assert!(!report.changed);
}

#[test]
fn refresh_template_fails_when_source_is_missing() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let source_path = dir.path().join("missing.yaml");

    let error = refresh_default_config_template_from_source(&paths, &source_path)
        .expect_err("missing source should fail");

    assert!(error
        .to_string()
        .contains("missing default config template source"));
}

#[test]
fn upgrade_preserves_dynamic_storage_backends_when_valid() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let template_path = write_template(dir.path());
    let mut old = default_yaml();
    let s3 = serde_yaml::from_str::<YamlValue>(
        r#"
type: s3
root: /talos-files
bucket: talos-files
region: us-east-1
"#,
    )
    .expect("s3 backend should parse");
    set_path_for_test(&mut old, &["storage", "files", "backends", "s3"], s3);
    set_path_for_test(
        &mut old,
        &["storage", "files", "default"],
        YamlValue::String("s3".to_string()),
    );
    write_existing(&paths, &old);

    let report = upgrade_default_config_from_template(&paths, &template_path)
        .expect("config should upgrade");

    let normalized = read_yaml_file(&paths.config_file).expect("normalized config should read");
    assert!(get_path_for_test(&normalized, &["storage", "files", "backends", "s3"]).is_some());
    assert_eq!(
        get_path_for_test(&normalized, &["storage", "files", "default"]),
        Some(&YamlValue::String("s3".to_string()))
    );
    assert!(!report
        .removed_paths
        .iter()
        .any(|path| path == "storage.files.backends.s3"));
    validate_config_value(&normalized, &RuntimeEnv::default())
        .expect("normalized config should strict-load");
}

#[test]
fn upgrade_preserves_custom_default_storage_backend_without_template_local_backend() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let template_path = write_template(dir.path());
    let mut old = default_yaml();
    let backends = serde_yaml::from_str::<YamlValue>(
        r#"
minio:
  type: s3
  root: /talos-e2e
  bucket: talos-files
  region: us-east-1
  endpoint: http://127.0.0.1:9000
  access_key_id: talos-files-e2e
  secret_access_key: talos-files-e2e-secret
"#,
    )
    .expect("s3 backends should parse");
    set_path_for_test(&mut old, &["storage", "files", "backends"], backends);
    set_path_for_test(
        &mut old,
        &["storage", "files", "default"],
        YamlValue::String("minio".to_string()),
    );
    write_existing(&paths, &old);

    let report = upgrade_default_config_from_template(&paths, &template_path)
        .expect("config should upgrade");

    let normalized = read_yaml_file(&paths.config_file).expect("normalized config should read");
    assert!(get_path_for_test(&normalized, &["storage", "files", "backends", "minio"]).is_some());
    assert_eq!(
        get_path_for_test(&normalized, &["storage", "files", "default"]),
        Some(&YamlValue::String("minio".to_string()))
    );
    assert!(!report
        .removed_paths
        .iter()
        .any(|path| path == "storage.files.backends.minio"));
    assert!(!report
        .defaulted_paths
        .iter()
        .any(|path| path == "storage.files.default"));
    validate_config_value(&normalized, &RuntimeEnv::default())
        .expect("normalized config should strict-load");
}

#[test]
fn upgrade_defaults_runtime_invalid_values() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let template_path = write_template(dir.path());
    let mut old = default_yaml();
    set_path_for_test(
        &mut old,
        &["storage", "files", "default"],
        YamlValue::String("missing".to_string()),
    );
    write_existing(&paths, &old);

    let report = upgrade_default_config_from_template(&paths, &template_path)
        .expect("config should upgrade");

    assert!(report.changed);
    assert!(report
        .defaulted_paths
        .iter()
        .any(|path| path == "storage.files.default"));
    let normalized = read_yaml_file(&paths.config_file).expect("normalized config should read");
    assert_eq!(
        get_path_for_test(&normalized, &["storage", "files", "default"]),
        Some(&YamlValue::String("local".to_string()))
    );
    validate_config_value(&normalized, &RuntimeEnv::default())
        .expect("normalized config should strict-load");
}

#[test]
fn malformed_yaml_does_not_overwrite_existing_config() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let template_path = write_template(dir.path());
    std::fs::create_dir_all(&paths.conf_dir).expect("config directory should be created");
    std::fs::write(&paths.config_file, "agent: [").expect("malformed config should be written");

    let error = upgrade_default_config_from_template(&paths, &template_path)
        .expect_err("malformed config should fail");

    assert!(error.to_string().contains("parse config yaml"));
    assert_eq!(
        std::fs::read_to_string(&paths.config_file).expect("config should remain readable"),
        "agent: ["
    );
    let backups = std::fs::read_dir(&paths.conf_dir)
        .expect("config dir should list")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().contains(".bak."))
        .count();
    assert_eq!(backups, 0);
}

#[test]
fn upgrade_preserves_custom_providers_when_legacy_template_omits_section() {
    let dir = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(dir.path().join("home"));
    let mut template = template_yaml();
    remove_path_for_test(&mut template, &["llm", "custom_providers"]);
    let template_path = dir.path().join("template.yaml");
    std::fs::write(&template_path, serde_yaml::to_string(&template).unwrap()).unwrap();
    let custom: YamlValue = serde_yaml::from_str("llm-gateway:\n  name: LLM Gateway\n  protocol: chat\n  base_url: http://localhost:8000/v1\n  models:\n    - id: model\n      request_parameters:\n        chat_template_kwargs: {enable_thinking: true}\n").unwrap();
    let mut saved = template.clone();
    set_path_for_test(&mut saved, &["llm", "custom_providers"], custom.clone());
    set_path_for_test(
        &mut saved,
        &["agent", "inner_model"],
        serde_yaml::from_str("provider: llm-gateway\nid: model\n").unwrap(),
    );
    write_existing(&paths, &saved);
    upgrade_default_config_from_template(&paths, &template_path).unwrap();
    let upgraded = read_yaml_file(&paths.config_file).unwrap();
    assert_eq!(
        get_path_for_test(&upgraded, &["agent", "inner_model"]),
        get_path_for_test(&saved, &["agent", "inner_model"])
    );
    assert_eq!(
        get_path_for_test(&upgraded, &["llm", "custom_providers"]),
        Some(&custom)
    );
    let mut invalid = upgraded.clone();
    set_path_for_test(
        &mut invalid,
        &["llm", "custom_providers", "llm-gateway", "models"],
        YamlValue::String("invalid-catalog".into()),
    );
    write_existing(&paths, &invalid);
    let original = std::fs::read(&paths.config_file).unwrap();
    let backup_count = || {
        std::fs::read_dir(&paths.conf_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".bak."))
            .count()
    };
    let backups_before = backup_count();
    let error = upgrade_default_config_from_template(&paths, &template_path)
        .expect_err("an invalid operator catalog must not be erased");
    assert_eq!(error.error_code(), talos_error::ErrorCode::InvalidRequest);
    assert_eq!(std::fs::read(&paths.config_file).unwrap(), original);
    assert_eq!(backup_count(), backups_before);
}

#[test]
fn packaged_template_preserves_an_enabled_talo_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let template_path = dir.path().join("talos.yaml.template");
    let template = include_str!("../../../../../conf/talos-prod.yaml");
    std::fs::write(&template_path, template).unwrap();
    let mut config: YamlValue = serde_yaml::from_str(template).unwrap();
    set_path_for_test(&mut config, &["gateway", "auth"], YamlValue::Bool(true));
    set_path_for_test(
        &mut config,
        &["agent_node", "control_plane"],
        serde_yaml::from_str(
            "bind_address: 127.0.0.1:9443\ntls_certificate_file: /fixture/tls.crt\ntls_private_key_file: /fixture/tls.key",
        )
        .unwrap(),
    );
    let runtime: YamlValue = serde_yaml::from_str(
        "kind: DockerEngine\nimage: registry.example/worker@sha256:0000000000000000000000000000000000000000000000000000000000000000\ncontrol_plane_endpoint: https://agent.example",
    )
    .unwrap();
    set_path_for_test(
        &mut config,
        &["talos", "worker", "runtime"],
        runtime.clone(),
    );
    write_existing(&paths, &config);

    upgrade_default_config_from_template(&paths, &template_path).unwrap();
    let normalized = read_yaml_file(&paths.config_file).unwrap();
    assert_eq!(
        get_path_for_test(&normalized, &["talos", "worker", "runtime"]),
        Some(&runtime)
    );
}

#[test]
fn managed_profiles_preserve_valid_operator_owned_deepseek_aliases() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    for profile in ["talos.yaml", "talos-prod.yaml", "talos-dev.yaml"] {
        for alias in ["deepseek-v4-flash", "deepseek-v4-flash-vision-exp"] {
            let dir = tempfile::tempdir().unwrap();
            let paths = TalosPaths::from_home(dir.path().join("home"));
            let template_path = repo_root.join("conf").join(profile);
            let mut saved = read_yaml_file(&template_path).unwrap();
            saved["llm"]["deepseek"]["models"][0]["id"] = YamlValue::String(alias.to_owned());
            saved["llm"]["model"] = YamlValue::String(alias.to_owned());
            saved["agent"]["inner_model"]["id"] = YamlValue::String(alias.to_owned());
            validate_config_value(&saved, &RuntimeEnv::default()).unwrap();
            let expected_llm = saved["llm"].clone();
            let expected_inner = saved["agent"]["inner_model"].clone();
            remove_path_for_test(&mut saved, &["cloud", "agent_trusted_ca_file"]);
            write_existing(&paths, &saved);

            let report = upgrade_default_config_from_template(&paths, &template_path).unwrap();
            assert!(report.changed);
            let actual = read_yaml_file(&paths.config_file).unwrap();
            assert_eq!(actual["llm"], expected_llm, "{profile}: {alias}");
            assert_eq!(
                actual["agent"]["inner_model"], expected_inner,
                "{profile}: {alias}"
            );
            validate_config_value(&actual, &RuntimeEnv::default()).unwrap();
        }
    }
}

#[test]
fn upgrade_defaults_and_preserves_provider_tls_policy() {
    let dir = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(dir.path().join("home"));
    let template = write_template(dir.path());
    let mut saved = template_yaml();
    remove_path_for_test(&mut saved, &["llm", "openai", "tls_insecure_skip_verify"]);
    set_path_for_test(
        &mut saved,
        &["llm", "anthropic", "tls_insecure_skip_verify"],
        YamlValue::Bool(true),
    );
    let custom = serde_yaml::from_str("gateway:\n  name: Gateway\n  protocol: chat\n  base_url: https://example.com/v1\n  tls_insecure_skip_verify: true\n  models: [{id: model}]\nlegacy:\n  name: Legacy\n  protocol: chat\n  base_url: https://example.com/v1\n  models: [{id: model}]\n").unwrap();
    set_path_for_test(&mut saved, &["llm", "custom_providers"], custom);
    write_existing(&paths, &saved);
    upgrade_default_config_from_template(&paths, &template).unwrap();
    let upgraded = read_yaml_file(&paths.config_file).unwrap();
    assert_eq!(
        get_path_for_test(&upgraded, &["llm", "openai", "tls_insecure_skip_verify"]),
        Some(&YamlValue::Bool(false))
    );
    let config: Config = serde_yaml::from_value(upgraded).unwrap();
    assert!(!config.llm.openai.tls_insecure_skip_verify);
    assert!(config.llm.anthropic.tls_insecure_skip_verify);
    assert!(
        config.llm.custom_providers["gateway"]
            .config
            .tls_insecure_skip_verify
    );
    assert!(
        !config.llm.custom_providers["legacy"]
            .config
            .tls_insecure_skip_verify
    );
}
