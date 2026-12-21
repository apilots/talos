use super::*;

fn write_template_value(path: &Path, value: &YamlValue) {
    let yaml = serde_yaml::to_string(value).expect("template should serialize");
    std::fs::write(path, yaml).expect("template should be written");
}

fn write_template(root: &Path) -> PathBuf {
    let template_path = root.join("talos.yaml.template");
    write_template_value(&template_path, &template_yaml());
    template_path
}

fn write_existing(paths: &TalosPaths, value: &YamlValue) {
    std::fs::create_dir_all(&paths.conf_dir).expect("config directory should be created");
    let yaml = serde_yaml::to_string(value).expect("yaml should serialize");
    std::fs::write(&paths.config_file, yaml).expect("existing config should be written");
}

fn upgrade_fixture(home_dir: &str) -> (tempfile::TempDir, TalosPaths, PathBuf) {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(home_dir));
    let template_path = write_template(dir.path());
    (dir, paths, template_path)
}

fn backup_count(conf_dir: &Path) -> usize {
    std::fs::read_dir(conf_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().contains(".bak."))
        .count()
}

fn template_yaml() -> YamlValue {
    let mut value = serde_yaml::to_value(Config::default()).expect("default config should encode");
    remove_path_for_test(&mut value, &["logging", "file"]);
    remove_path_for_test(&mut value, &["storage", "connection_string"]);
    value
}

fn yaml_parse(raw: &str) -> YamlValue {
    serde_yaml::from_str(raw).expect("yaml literal should parse")
}

fn yaml_str(value: &str) -> YamlValue {
    YamlValue::String(value.to_owned())
}

fn remove_path_for_test(root: &mut YamlValue, path: &[&str]) {
    let mut cursor = root;
    for segment in &path[..path.len() - 1] {
        let YamlValue::Mapping(map) = cursor else {
            return;
        };
        let Some(next) = map.get_mut(YamlValue::String((*segment).to_string())) else {
            return;
        };
        cursor = next;
    }
    if let YamlValue::Mapping(map) = cursor {
        map.remove(YamlValue::String(path[path.len() - 1].to_string()));
    }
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

fn run_upgrade_and_read(
    paths: &TalosPaths,
    template_path: &Path,
) -> (ConfigUpgradeReport, YamlValue) {
    let report =
        upgrade_default_config_from_template(paths, template_path).expect("config should upgrade");
    let normalized = read_yaml_file(&paths.config_file).expect("normalized config should read");
    validate_config_value(&normalized, &RuntimeEnv::default())
        .expect("normalized config should strict-load");
    (report, normalized)
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

#[test]
fn upgrade_removes_retired_config_without_changing_worker_identity() {
    for (transport, central) in [("outbound", false), ("direct", false), ("direct", true)] {
        let dir = tempfile::tempdir().unwrap();
        let paths = TalosPaths::from_home(dir.path().join(".talos"));
        let template_path = write_template(dir.path());
        let mut old = template_yaml();
        set_path_for_test(&mut old, &["gateway", "auth"], YamlValue::Bool(true));
        set_path_for_test(&mut old, &["mode"], yaml_str("cloud"));
        set_path_for_test(
            &mut old,
            &["desktop"],
            yaml_parse("connection_mode: local\nenrollment_pending: true\n"),
        );
        let mut runner = yaml_parse("node_id: a03f484f-dfb3-4bf8-8796-35c6ce239d31\ncontrol_plane_endpoint: https://agent.example\ncredential_file: /private/node.credential\ntransport: outbound\ntrusted_ca_file: /private/ca.crt\n");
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
            yaml_parse("bind_address: 0.0.0.0:18801\ntls: null\n"),
        );
        if transport == "direct" {
            set_path_for_test(&mut runner, &["transport"], yaml_str("direct"));
            set_path_for_test(&mut old, &["agent_node", "runner"], runner.clone());
            set_path_for_test(
                &mut old,
                &["agent_node", "worker_rpc", "tls"],
                yaml_parse("certificate_file: /private/worker.crt\nprivate_key_file: /private/worker.key\n"),
            );
        }
        if central {
            set_path_for_test(
                &mut old,
                &["agent_node", "control_plane"],
                yaml_parse("bind_address: 127.0.0.1:18800\ntls_certificate_file: /private/server.crt\ntls_private_key_file: /private/server.key\n"),
            );
            set_path_for_test(
                &mut old,
                &["agent_node", "worker_rpc", "tls"],
                YamlValue::Null,
            );
        }
        let mut current = old.clone();
        for path in [
            vec!["mode"],
            vec!["desktop"],
            vec!["agent_node", "worker_rpc"],
        ] {
            remove_path_for_test(&mut current, &path);
        }
        let expected_nodes = get_path_for_test(&current, &["agent_node"])
            .unwrap()
            .clone();
        validate_config_value(&current, &RuntimeEnv::default()).unwrap();
        if central {
            set_path_for_test(
                &mut old,
                &["agent_node", "control_plane", "trusted_node_ca_file"],
                yaml_str("/private/retired-worker-ca.crt"),
            );
        }
        write_existing(&paths, &old);
        std::fs::write(&credential, "existing-registration-credential").unwrap();

        let (report, normalized) = run_upgrade_and_read(&paths, &template_path);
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
    let docker_defaults = read_yaml_file(&repo_root().join("build/worker/runner.yaml")).unwrap();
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
            write_template_value(&template_path, &template);
            if docker && saved_transport.is_none() {
                write_existing(&paths, &template_yaml());
                let (_, unconfigured) = run_upgrade_and_read(&paths, &template_path);
                assert_eq!(
                    get_path_for_test(&unconfigured, &["agent_node", "runner"]),
                    Some(&YamlValue::Null)
                );
            }
            let mut original = template_yaml();
            let mut runner = yaml_parse("node_id: a03f484f-dfb3-4bf8-8796-35c6ce239d31\ncontrol_plane_endpoint: https://private-server.example\ncredential_file: /private/worker.credential\ntrusted_ca_file: /private/server-ca.crt\n");
            if let Some(transport) = saved_transport {
                set_path_for_test(&mut runner, &["transport"], yaml_parse(transport));
            }
            set_path_for_test(&mut original, &["agent_node", "runner"], runner.clone());
            write_existing(&paths, &original);
            let (report, normalized) = run_upgrade_and_read(&paths, &template_path);
            let mut expected = runner;
            if docker && matches!(saved_transport, None | Some("null")) {
                set_path_for_test(&mut expected, &["transport"], yaml_str("direct"));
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
    let (_dir, paths, template_path) = upgrade_fixture("home");
    let mut saved = template_yaml();
    remove_path_for_test(&mut saved, &["agent", "kernel", "tools", "environment"]);
    write_existing(&paths, &saved);

    let (report, normalized) = run_upgrade_and_read(&paths, &template_path);
    assert!(report.changed);
    assert_eq!(
        get_path_for_test(
            &normalized,
            &["agent", "kernel", "tools", "environment", "path_prepend"]
        ),
        Some(&YamlValue::Sequence(Vec::new()))
    );
}

#[test]
fn managed_profile_upgrade_preserves_saved_runtime_preferences() {
    let root = repo_root();
    for profile in ["talos.yaml", "talos-prod.yaml", "talos-dev.yaml"] {
        let dir = tempfile::tempdir().unwrap();
        let paths = TalosPaths::from_home(dir.path().join("home"));
        let template_path = root.join("conf").join(profile);
        let mut saved = read_yaml_file(&template_path).unwrap();
        assert_eq!(
            get_path_for_test(&saved, &["llm", "openai", "protocol"]).and_then(YamlValue::as_str),
            Some("responses"),
            "{profile}"
        );
        saved["llm"]["openai"]["models"] =
            yaml_parse("[{id: gpt-5.4-mini, context_window: 400000}]");
        saved["llm"]["bailian"]["models"]
            .as_sequence_mut()
            .unwrap()
            .retain(|model| !model["id"].as_str().unwrap().starts_with("qwen3.8-"));
        for (path, value) in [
            (&["llm", "provider"][..], "openai"),
            (&["llm", "model"][..], "gpt-5.4-mini"),
            (&["llm", "openai", "protocol"][..], "chat"),
            (&["agent", "identity"][..], "PERSONA.md"),
            (&["agent", "message_queue", "max_messages_per_session"][..], "23"),
            (&["agent", "timeline_replay_batch_size"][..], "128"),
            (&["agent", "agents"][..], "[{id: researcher, name: Researcher, enabled: true}]"),
            (&["agent", "kernel", "compaction", "model"][..], "deepseek-v4-flash"),
            (&["agent", "kernel", "tools", "bash", "default_timeout_ms"][..], "90000"),
            (&["agent", "kernel", "tools", "enable_dynamic_tools"][..], "true"),
            (&["agent", "kernel", "tools", "dynamic", "response_timeout_ms"][..], "45000"),
            (&["agent", "kernel", "tools", "mcp_runtime", "enable_tools"][..], "false"),
            (&["logging", "timezone"][..], "UTC"),
            (&["logging", "target_levels"][..], "{fixture::http: info, fixture::worker: debug}"),
            (&["llm", "ollama", "api_key"][..], "fixture-provider-key"),
            (&["llm", "deepseek", "http_timeouts"][..], "{connect_secs: 12, response_secs: 180, stream_idle_secs: 150, stream_total_secs: 1200}"),
            (&["llm", "openai", "http_timeouts"][..], "{connect_secs: 11, response_secs: 130, stream_idle_secs: 100, stream_total_secs: 950}"),
            (&["channels", "discord", "token"][..], "fixture-channel-token"),
            (&["channels", "discord", "allow_from"][..], "[fixture-user]"),
        ] {
            set_path_for_test(&mut saved, path, yaml_parse(value));
        }
        let configured_path = [dir.path().join("first bin"), dir.path().join("second bin")];
        set_path_for_test(
            &mut saved,
            &["agent", "kernel", "tools", "environment", "path_prepend"],
            serde_yaml::to_value(configured_path).unwrap(),
        );
        remove_path_for_test(&mut saved, &["cloud", "agent_trusted_ca_file"]);
        let mut expected: Config = serde_yaml::from_value(saved.clone()).unwrap();
        expected.llm.openai.protocol = Some(crate::LlmProtocol::Responses);
        set_path_for_test(
            &mut saved,
            &["agent", "command_idempotency_ttl_hours"],
            yaml_parse("72"),
        );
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
        assert!(
            report
                .removed_paths
                .contains(&"agent.command_idempotency_ttl_hours".to_string()),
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
    let root = repo_root();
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
            let template_path = root.join("conf").join(profile);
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
            let c = &mut config.agent.kernel.compaction;
            c.trigger_ratio_percent = 95;
            c.hard_ratio_percent = 99;
            c.recent_messages_max_chars = 10000;
            c.compacted_recent_messages_max_chars = 9000;
            c.summary_max_chars = 5000;
            c.compacted_summary_max_chars = 4000;
            c.tool_exchange_max_chars = 5000;
            c.compacted_tool_exchange_max_chars = 4000;
            c.retrieved_memory_max_chars = 5000;
            c.compacted_retrieved_memory_max_chars = 4000;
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
            for path in [
                &["logging", "file"][..],
                &["storage", "connection_string"][..],
                &["agent", "kernel", "timezone"][..],
                &["cloud", "agent_trusted_ca_file"][..],
            ] {
                remove_path_for_test(&mut saved, path);
            }
            let expected: Config = serde_yaml::from_value(saved.clone()).unwrap();
            expected.validate_runtime().unwrap();
            if variant == "retired-mode" {
                set_path_for_test(&mut saved, &["mode"], yaml_str("local"));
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
                    assert_eq!(backup_count(&paths.conf_dir), 0);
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
    let (_dir, paths, template_path) = upgrade_fixture(".talos");
    let mut old = template_yaml();
    set_path_for_test(&mut old, &["mode"], yaml_str("local"));
    set_path_for_test(
        &mut old,
        &["agent_node", "runner"],
        yaml_parse("node_id: a03f484f-dfb3-4bf8-8796-35c6ce239d31\ncontrol_plane_endpoint: http://agent.example\ncredential_file: /private/node.credential\ntransport: direct\n"),
    );
    write_existing(&paths, &old);
    let original = std::fs::read(&paths.config_file).unwrap();
    let error = upgrade_default_config_from_template(&paths, &template_path).unwrap_err();
    assert_eq!(error.error_code(), talos_error::ErrorCode::InvalidRequest);
    assert_eq!(std::fs::read(&paths.config_file).unwrap(), original);
}

#[test]
fn upgrade_removes_legacy_keys_and_defaults_invalid_values() {
    let (_dir, paths, template_path) = upgrade_fixture(".talos");
    let mut old = template_yaml();
    set_path_for_test(
        &mut old,
        &["agent", "kernel", "memory"],
        YamlValue::Mapping(Mapping::new()),
    );
    set_path_for_test(
        &mut old,
        &["agent", "kernel", "tools", "web_search", "provider"],
        yaml_str("duckduckgo"),
    );
    set_path_for_test(
        &mut old,
        &["agent", "kernel", "tools", "web_search", "duckduckgo"],
        YamlValue::Mapping(Mapping::new()),
    );
    set_path_for_test(&mut old, &["llm", "model"], yaml_str("user-model"));
    write_existing(&paths, &old);

    let (report, normalized) = run_upgrade_and_read(&paths, &template_path);
    assert!(report.changed);
    assert!(report
        .backup_path
        .as_ref()
        .is_some_and(|path| path.is_file()));
    assert!(report
        .removed_paths
        .iter()
        .any(|p| p == "agent.kernel.memory"));
    assert!(report
        .removed_paths
        .iter()
        .any(|p| p == "agent.kernel.tools.web_search.duckduckgo"));
    assert!(report
        .defaulted_paths
        .iter()
        .any(|p| p == "agent.kernel.tools.web_search.provider"));
    assert!(get_path_for_test(&normalized, &["agent", "kernel", "memory"]).is_none());
    assert_eq!(
        get_path_for_test(
            &normalized,
            &["agent", "kernel", "tools", "web_search", "provider"]
        ),
        Some(&yaml_str("firecrawl"))
    );
    assert_eq!(
        get_path_for_test(&normalized, &["llm", "model"]),
        Some(&yaml_str("user-model"))
    );
}

#[test]
fn upgrade_adds_missing_current_defaults() {
    let (_dir, paths, template_path) = upgrade_fixture(".talos");
    let mut old = template_yaml();
    for key in ["memory", "automation", "workspaces"] {
        remove_path_for_test(&mut old, &[key]);
    }
    write_existing(&paths, &old);

    let (report, normalized) = run_upgrade_and_read(&paths, &template_path);
    assert!(report.changed);
    for key in ["memory", "automation", "workspaces"] {
        assert!(report.added_paths.iter().any(|path| path == key));
        assert!(get_path_for_test(&normalized, &[key]).is_some());
    }
}

#[test]
fn upgrade_preserves_configured_agent_node_listener() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let template_path = dir.path().join("talos.yaml.template");
    let mut template = template_yaml();
    set_path_for_test(&mut template, &["gateway", "auth"], YamlValue::Bool(true));
    write_template_value(&template_path, &template);
    let mut old = template;
    set_path_for_test(
        &mut old,
        &["agent_node", "control_plane"],
        yaml_parse("bind_address: 127.0.0.1:18800\ntls_certificate_file: /tmp/control.crt\ntls_private_key_file: /tmp/control.key\n"),
    );
    write_existing(&paths, &old);

    let (report, normalized) = run_upgrade_and_read(&paths, &template_path);
    assert!(!report
        .removed_paths
        .iter()
        .any(|path| path.starts_with("agent_node")));
    assert_eq!(
        get_path_for_test(
            &normalized,
            &["agent_node", "control_plane", "bind_address"]
        ),
        Some(&yaml_str("127.0.0.1:18800"))
    );
}

#[test]
fn refresh_template_copies_source_when_target_is_missing() {
    let (_dir, paths, source_path) = upgrade_fixture(".talos");
    let report = refresh_default_config_template_from_source(&paths, &source_path).unwrap();
    assert!(report.changed);
    assert_eq!(report.source_path, source_path);
    assert_eq!(report.target_path, paths.config_template_file);
    assert_eq!(
        std::fs::read_to_string(&report.target_path).unwrap(),
        std::fs::read_to_string(&report.source_path).unwrap()
    );
}

#[test]
fn refresh_template_overwrites_stale_target() {
    let (_dir, paths, source_path) = upgrade_fixture(".talos");
    std::fs::create_dir_all(&paths.conf_dir).unwrap();
    std::fs::write(&paths.config_template_file, "stale: true\n").unwrap();
    let report = refresh_default_config_template_from_source(&paths, &source_path).unwrap();
    assert!(report.changed);
    assert_eq!(
        std::fs::read_to_string(&paths.config_template_file).unwrap(),
        std::fs::read_to_string(&source_path).unwrap()
    );
}

#[test]
fn refresh_template_reports_unchanged_target() {
    let (_dir, paths, source_path) = upgrade_fixture(".talos");
    refresh_default_config_template_from_source(&paths, &source_path).unwrap();
    assert!(
        !refresh_default_config_template_from_source(&paths, &source_path)
            .unwrap()
            .changed
    );
}

#[test]
fn refresh_template_fails_when_source_is_missing() {
    let (dir, paths, _template_path) = upgrade_fixture(".talos");
    let error =
        refresh_default_config_template_from_source(&paths, &dir.path().join("missing.yaml"))
            .expect_err("missing source should fail");
    assert!(error
        .to_string()
        .contains("missing default config template source"));
}

#[test]
fn upgrade_preserves_dynamic_storage_backends_when_valid() {
    let (_dir, paths, template_path) = upgrade_fixture(".talos");
    let mut old = template_yaml();
    let s3 = yaml_parse("type: s3\nroot: /talos-files\nbucket: talos-files\nregion: us-east-1\n");
    set_path_for_test(&mut old, &["storage", "files", "backends", "s3"], s3);
    set_path_for_test(&mut old, &["storage", "files", "default"], yaml_str("s3"));
    write_existing(&paths, &old);

    let (report, normalized) = run_upgrade_and_read(&paths, &template_path);
    assert!(get_path_for_test(&normalized, &["storage", "files", "backends", "s3"]).is_some());
    assert_eq!(
        get_path_for_test(&normalized, &["storage", "files", "default"]),
        Some(&yaml_str("s3"))
    );
    assert!(!report
        .removed_paths
        .iter()
        .any(|path| path == "storage.files.backends.s3"));
}

#[test]
fn upgrade_preserves_custom_default_storage_backend_without_template_local_backend() {
    let (_dir, paths, template_path) = upgrade_fixture(".talos");
    let mut old = template_yaml();
    let backends = yaml_parse("minio:\n  type: s3\n  root: /talos-e2e\n  bucket: talos-files\n  region: us-east-1\n  endpoint: http://127.0.0.1:9000\n  access_key_id: talos-files-e2e\n  secret_access_key: talos-files-e2e-secret\n");
    set_path_for_test(&mut old, &["storage", "files", "backends"], backends);
    set_path_for_test(
        &mut old,
        &["storage", "files", "default"],
        yaml_str("minio"),
    );
    write_existing(&paths, &old);

    let (report, normalized) = run_upgrade_and_read(&paths, &template_path);
    assert!(get_path_for_test(&normalized, &["storage", "files", "backends", "minio"]).is_some());
    assert_eq!(
        get_path_for_test(&normalized, &["storage", "files", "default"]),
        Some(&yaml_str("minio"))
    );
    assert!(!report
        .removed_paths
        .iter()
        .any(|path| path == "storage.files.backends.minio"));
    assert!(!report
        .defaulted_paths
        .iter()
        .any(|path| path == "storage.files.default"));
}

#[test]
fn upgrade_defaults_runtime_invalid_values() {
    let (_dir, paths, template_path) = upgrade_fixture(".talos");
    let mut old = template_yaml();
    set_path_for_test(
        &mut old,
        &["storage", "files", "default"],
        yaml_str("missing"),
    );
    write_existing(&paths, &old);

    let (report, normalized) = run_upgrade_and_read(&paths, &template_path);
    assert!(report.changed);
    assert!(report
        .defaulted_paths
        .iter()
        .any(|path| path == "storage.files.default"));
    assert_eq!(
        get_path_for_test(&normalized, &["storage", "files", "default"]),
        Some(&yaml_str("local"))
    );
}

#[test]
fn malformed_yaml_does_not_overwrite_existing_config() {
    let (_dir, paths, template_path) = upgrade_fixture(".talos");
    std::fs::create_dir_all(&paths.conf_dir).unwrap();
    std::fs::write(&paths.config_file, "agent: [").unwrap();
    let error = upgrade_default_config_from_template(&paths, &template_path).unwrap_err();
    assert!(error.to_string().contains("parse config yaml"));
    assert_eq!(
        std::fs::read_to_string(&paths.config_file).unwrap(),
        "agent: ["
    );
    assert_eq!(backup_count(&paths.conf_dir), 0);
}

#[test]
fn upgrade_preserves_provider_maps_when_legacy_template_omits_them() {
    let dir = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(dir.path().join("home"));
    let mut template = template_yaml();
    remove_path_for_test(&mut template, &["llm", "custom_providers"]);
    remove_path_for_test(&mut template, &["agent", "providers"]);
    let template_path = dir.path().join("template.yaml");
    write_template_value(&template_path, &template);
    let custom = yaml_parse("llm-gateway:\n  name: LLM Gateway\n  protocol: chat\n  base_url: http://localhost:8000/v1\n  models:\n    - id: model\n      request_parameters:\n        chat_template_kwargs: {enable_thinking: true}\n");
    let mut saved = template.clone();
    set_path_for_test(&mut saved, &["llm", "custom_providers"], custom.clone());
    let defaults = yaml_parse("codex: {permission_mode: ask_for_approval}");
    set_path_for_test(&mut saved, &["agent", "providers"], defaults.clone());
    set_path_for_test(
        &mut saved,
        &["agent", "inner_model"],
        yaml_parse("provider: llm-gateway\nid: model\n"),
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
    assert_eq!(
        get_path_for_test(&upgraded, &["agent", "providers"]),
        Some(&defaults)
    );

    let mut invalid = upgraded.clone();
    set_path_for_test(
        &mut invalid,
        &["llm", "custom_providers", "llm-gateway", "models"],
        yaml_str("invalid-catalog"),
    );
    write_existing(&paths, &invalid);
    let original = std::fs::read(&paths.config_file).unwrap();
    let backups_before = backup_count(&paths.conf_dir);
    let error = upgrade_default_config_from_template(&paths, &template_path)
        .expect_err("an invalid operator catalog must not be erased");
    assert_eq!(error.error_code(), talos_error::ErrorCode::InvalidRequest);
    assert_eq!(std::fs::read(&paths.config_file).unwrap(), original);
    assert_eq!(backup_count(&paths.conf_dir), backups_before);
}

#[test]
fn packaged_template_preserves_an_enabled_talo_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let template_path = dir.path().join("talos.yaml.template");
    let template = include_str!("../../../../../conf/talos-prod.yaml");
    std::fs::write(&template_path, template).unwrap();
    let mut config = yaml_parse(template);
    set_path_for_test(&mut config, &["gateway", "auth"], YamlValue::Bool(true));
    set_path_for_test(
        &mut config,
        &["agent_node", "control_plane"],
        yaml_parse("bind_address: 127.0.0.1:9443\ntls_certificate_file: /fixture/tls.crt\ntls_private_key_file: /fixture/tls.key"),
    );
    let runtime = yaml_parse("kind: DockerEngine\nimage: registry.example/worker@sha256:0000000000000000000000000000000000000000000000000000000000000000\ncontrol_plane_endpoint: https://agent.example");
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
    let root = repo_root();
    for profile in ["talos.yaml", "talos-prod.yaml", "talos-dev.yaml"] {
        for alias in ["deepseek-v4-flash", "deepseek-v4-flash-vision-exp"] {
            let dir = tempfile::tempdir().unwrap();
            let paths = TalosPaths::from_home(dir.path().join("home"));
            let template_path = root.join("conf").join(profile);
            let mut saved = read_yaml_file(&template_path).unwrap();
            saved["llm"]["deepseek"]["models"][0]["id"] = yaml_str(alias);
            saved["llm"]["model"] = yaml_str(alias);
            saved["agent"]["inner_model"]["id"] = yaml_str(alias);
            validate_config_value(&saved, &RuntimeEnv::default()).unwrap();
            let expected_llm = saved["llm"].clone();
            let expected_inner = saved["agent"]["inner_model"].clone();
            remove_path_for_test(&mut saved, &["cloud", "agent_trusted_ca_file"]);
            write_existing(&paths, &saved);

            let (report, actual) = run_upgrade_and_read(&paths, &template_path);
            assert!(report.changed);
            assert_eq!(actual["llm"], expected_llm, "{profile}: {alias}");
            assert_eq!(
                actual["agent"]["inner_model"], expected_inner,
                "{profile}: {alias}"
            );
        }
    }
}

#[test]
fn upgrade_defaults_and_preserves_provider_tls_policy() {
    let (_dir, paths, template) = upgrade_fixture("home");
    let mut saved = template_yaml();
    remove_path_for_test(&mut saved, &["llm", "openai", "tls_insecure_skip_verify"]);
    set_path_for_test(
        &mut saved,
        &["llm", "anthropic", "tls_insecure_skip_verify"],
        YamlValue::Bool(true),
    );
    let custom = yaml_parse("gateway:\n  name: Gateway\n  protocol: chat\n  base_url: https://example.com/v1\n  tls_insecure_skip_verify: true\n  models: [{id: model}]\nlegacy:\n  name: Legacy\n  protocol: chat\n  base_url: https://example.com/v1\n  models: [{id: model}]\n");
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
