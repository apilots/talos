use super::*;

#[test]
fn model_environment_overrides_apply_to_the_selected_provider_only() {
    let dir = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(dir.path().join("home"));
    let path = dir.path().join("talos.yaml");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/talos.yaml");
    let yaml = std::fs::read_to_string(source).unwrap();
    std::fs::write(&path, &yaml).unwrap();
    std::fs::create_dir_all(paths.env_file.parent().unwrap()).unwrap();

    std::fs::write(
        &paths.env_file,
        "TALOS_LLM_PROVIDER=deepseek\nTALOS_LLM_DEEPSEEK_API_KEY=test-native\n",
    )
    .unwrap();
    let native = load_config_at(path.clone(), paths.clone()).unwrap();
    assert_eq!(native.worker.llm.model, "deepseek-flash");
    assert_eq!(
        native.worker.llm.deepseek.base_url.as_deref(),
        Some("https://api.deepseek.com")
    );
    assert_eq!(
        native.worker.llm.deepseek.models[0].reasoning_effort,
        crate::ReasoningEffort::High
    );
    assert_eq!(
        native.worker.llm.deepseek.api_key.as_deref(),
        Some("test-native")
    );
    let mut separate_inner: serde_yaml::Value = serde_yaml::from_str(&yaml).unwrap();
    separate_inner["worker"]["agent"]["inner_model"]["id"] = "deepseek-v4-pro".into();
    std::fs::write(&path, serde_yaml::to_string(&separate_inner).unwrap()).unwrap();
    std::fs::write(
        &paths.env_file,
        "TALOS_LLM_BASE_URL=http://127.0.0.1:1234/v1\n",
    )
    .unwrap();
    let endpoint_only = load_config_at(path.clone(), paths.clone()).unwrap();
    assert_eq!(
        endpoint_only.worker.agent.inner_model.unwrap().id,
        "deepseek-v4-pro"
    );
    std::fs::write(&path, &yaml).unwrap();

    std::fs::write(
        &paths.env_file,
        concat!(
            "TALOS_LLM_PROVIDER=baseten\n",
            "TALOS_LLM_MODEL=zai-org/GLM-5.3\n",
            "TALOS_LLM_BASE_URL=http://127.0.0.1:1234/v1\n",
            "TALOS_LLM_REASONING_EFFORT=max\n",
            "TALOS_LLM_CUSTOM_BASETEN_API_KEY=test-custom\n",
            "TALOS_LOG_FORMAT=json\n",
        ),
    )
    .unwrap();
    let custom = load_config_at(path.clone(), paths.clone()).unwrap();
    assert_eq!(custom.logging.format, "json");
    let selected = custom.current_provider_config().unwrap();
    assert_eq!(
        selected.base_url.as_deref(),
        Some("http://127.0.0.1:1234/v1")
    );
    assert_eq!(selected.api_key.as_deref(), Some("test-custom"));
    assert_eq!(
        selected
            .models
            .iter()
            .find(|model| model.id == custom.worker.llm.model)
            .unwrap()
            .reasoning_effort,
        crate::ReasoningEffort::Max
    );
    assert_eq!(custom.worker.agent.inner_model.unwrap().provider, "baseten");
    assert_eq!(
        custom.worker.llm.deepseek.models[0].reasoning_effort,
        crate::ReasoningEffort::High
    );

    std::fs::write(&paths.env_file, "TALOS_LLM_PROVIDER=baseten\n").unwrap();
    let defaults = load_config_at(path.clone(), paths.clone()).unwrap();
    assert_eq!(
        defaults.worker.llm.model,
        "deepseek-ai/DeepSeek-V4.1-Flash-1017"
    );
    assert_eq!(
        defaults
            .current_provider_config()
            .unwrap()
            .base_url
            .as_deref(),
        Some("https://inference.baseten.co/v1")
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), yaml);

    for invalid in [
        "TALOS_LLM_PROVIDER=missing\n",
        "TALOS_LLM_MODEL=missing\n",
        "TALOS_LLM_PROVIDER=baseten\nTALOS_LLM_MODEL=meta-models/muse-spark-open\nTALOS_LLM_REASONING_EFFORT=max\n",
    ] {
        std::fs::write(&paths.env_file, invalid).unwrap();
        assert!(load_config_at(path.clone(), paths.clone()).unwrap_err().is_code(talos_error::ErrorCode::InvalidRequest));
    }
}

#[test]
fn config_load_preserves_ordered_path_entries_and_rejects_malformed_entries() {
    let dir = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(dir.path().join("home"));
    let config_path = dir.path().join("talos.yaml");
    let valid = vec![dir.path().join("first bin"), dir.path().join("second bin")];
    let load = |path_prepend: Vec<PathBuf>| {
        let mut config = Config::default();
        config.worker.agent.kernel.tools.environment.path_prepend = path_prepend;
        let mut value = serde_json::to_value(config).unwrap();
        value["logging"].as_object_mut().unwrap().remove("file");
        value["storage"]
            .as_object_mut()
            .unwrap()
            .remove("connection_string");
        std::fs::write(&config_path, serde_yaml::to_string(&value).unwrap()).unwrap();
        load_config_at(config_path.clone(), paths.clone())
    };

    let loaded = load(valid.clone()).unwrap();
    assert_eq!(
        loaded.worker.agent.kernel.tools.environment.path_prepend,
        valid
    );

    #[cfg(unix)]
    let unjoinable = dir.path().join("malformed:bin");
    #[cfg(windows)]
    let unjoinable = dir.path().join("malformed\"bin");
    for bad_entry in [
        PathBuf::new(),
        PathBuf::from("relative/bin"),
        unjoinable,
        dir.path().join("malformed\0bin"),
    ] {
        let error = load(vec![valid[0].clone(), bad_entry]).unwrap_err();
        assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
        let message = error.to_api_error().message;
        assert!(message.contains("worker.agent.kernel.tools.environment.path_prepend[1]"));
        assert!(!message.contains("malformed"));
    }
}

#[test]
fn config_file_failures_preserve_the_filesystem_cause_and_public_explanation() {
    let directory = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(directory.path().join("home"));
    paths.ensure_base_dirs().unwrap();
    std::fs::create_dir(&paths.config_file).unwrap();
    let resource = write_resource_template(directory.path(), "server:\n  gateway: {}\n");
    let template = default_config_template_path(resource);
    let config = Config::default();
    let yaml = serde_yaml::to_string(&config).unwrap();
    let failures = [
        (
            copy_default_config_template_from_candidates(&paths, vec![template.clone()])
                .unwrap_err(),
            talos_fs::copy_file(&template, &paths.config_file).unwrap_err(),
        ),
        (
            save_config(&config, paths.config_file.to_str().unwrap()).unwrap_err(),
            talos_fs::std_fs()
                .write_file(&paths.config_file, &yaml)
                .unwrap_err(),
        ),
    ];
    for (propagated, original) in failures {
        assert_eq!(propagated.to_api_error(), original.to_api_error());
        assert!(std::error::Error::source(&propagated)
            .unwrap()
            .is::<std::io::Error>());
    }
}

fn write_resource_template(root: &Path, content: &str) -> PathBuf {
    let conf_dir = root.join("conf");
    std::fs::create_dir_all(&conf_dir).expect("resource conf dir should be created");
    let template_path = conf_dir.join("talos.yaml");
    std::fs::write(&template_path, content).expect("resource template should be written");
    root.to_path_buf()
}

#[test]
fn first_run_files_create_config_and_env_secret() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let resource_dir = write_resource_template(
        dir.path(),
        "worker:\n  llm:\n    anthropic:\n      api_key: ${TALOS_LLM_ANTHROPIC_API_KEY}\nserver:\n  gateway:\n    auth: true\n",
    );

    paths
        .ensure_base_dirs()
        .expect("base dirs should be created");
    copy_default_config_template_from_candidates(
        &paths,
        vec![default_config_template_path(resource_dir)],
    )
    .expect("default config should copy");
    ensure_runtime_env_file(&paths).expect("env file should be created");

    let config =
        std::fs::read_to_string(&paths.config_file).expect("default config should be written");
    let env = std::fs::read_to_string(&paths.env_file).expect("env file should be written");
    assert!(config.contains("gateway:"));
    assert!(config.contains("auth: true"));
    assert!(config.contains("${TALOS_LLM_ANTHROPIC_API_KEY}"));
    assert!(env.is_empty());
}

#[test]
fn first_run_files_do_not_overwrite_existing_config_or_secret() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let resource_dir = write_resource_template(dir.path(), "server:\n  gateway:\n    auth: true\n");
    paths
        .ensure_base_dirs()
        .expect("base dirs should be created");
    std::fs::write(
        &paths.config_file,
        "server:\n  gateway:\n    host: custom\n",
    )
    .expect("config should write");
    std::fs::write(&paths.env_file, "TALOS_CLOUD_API_TOKEN=existing\n").expect("env should write");

    if !paths.config_file.exists() {
        copy_default_config_template_from_candidates(
            &paths,
            vec![default_config_template_path(resource_dir)],
        )
        .expect("default config should copy");
    }
    ensure_runtime_env_file(&paths).expect("env should stay idempotent");

    let config = std::fs::read_to_string(&paths.config_file).expect("config should read");
    let env = std::fs::read_to_string(&paths.env_file).expect("env should read");
    assert_eq!(config, "server:\n  gateway:\n    host: custom\n");
    assert_eq!(env, "TALOS_CLOUD_API_TOKEN=existing\n");
}

#[test]
fn first_run_config_copy_fails_when_resource_template_is_missing() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    paths
        .ensure_base_dirs()
        .expect("base dirs should be created");

    let err = copy_default_config_template_from_candidates(
        &paths,
        vec![dir.path().join("missing/conf/talos.yaml")],
    )
    .expect_err("missing resource template should fail");

    assert!(err.to_string().contains("missing default config template"));
    assert!(err.to_string().contains("TALOS_RESOURCE_DIR"));
}

#[test]
fn migration_install_replaces_only_the_managed_directory() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    paths
        .ensure_base_dirs()
        .expect("base dirs should be created");
    std::fs::write(&paths.config_file, "custom: true\n").expect("config should be written");

    let existing = paths.conf_dir.join("migrations").join("sqlite");
    std::fs::create_dir_all(&existing).expect("existing migrations should be created");
    std::fs::write(existing.join("obsolete.sql"), "SELECT 0;")
        .expect("obsolete migration should be written");

    let source = dir.path().join("release").join("conf").join("migrations");
    std::fs::create_dir_all(source.join("sqlite")).expect("sqlite source should be created");
    std::fs::create_dir_all(source.join("postgres")).expect("postgres source should be created");
    std::fs::write(source.join("sqlite").join("001_init.sql"), "SELECT 1;")
        .expect("sqlite migration should be written");
    std::fs::write(source.join("postgres").join("README.md"), "Reserved")
        .expect("postgres marker should be written");

    let report = replace_migration_resources_from_candidates(
        &paths,
        crate::DatabaseType::Sqlite,
        vec![source],
    )
    .expect("migration resources should install");
    let selected = report.backend_dir;

    assert_eq!(selected, paths.conf_dir.join("migrations").join("sqlite"));
    assert_eq!(
        report.source_dir,
        dir.path().join("release").join("conf").join("migrations")
    );
    assert_eq!(report.target_dir, paths.conf_dir.join("migrations"));
    assert_eq!(report.database_type, crate::DatabaseType::Sqlite);
    assert!(report.changed);
    assert_eq!(
        std::fs::read_to_string(&paths.config_file).expect("config should remain readable"),
        "custom: true\n"
    );
    assert!(!selected.join("obsolete.sql").exists());
    assert!(selected.join("001_init.sql").is_file());
    assert!(paths
        .conf_dir
        .join("migrations")
        .join("postgres")
        .join("README.md")
        .is_file());
}

#[test]
fn migration_install_returns_the_configured_backend_directory() {
    let dir = tempfile::tempdir().expect("temp dir should be created");
    let paths = TalosPaths::from_home(dir.path().join(".talos"));
    let source = dir.path().join("release").join("conf").join("migrations");
    std::fs::create_dir_all(source.join("sqlite")).expect("sqlite source should be created");
    std::fs::create_dir_all(source.join("postgres")).expect("postgres source should be created");

    let report = replace_migration_resources_from_candidates(
        &paths,
        crate::DatabaseType::Postgres,
        vec![source],
    )
    .expect("postgres migration path should resolve");

    assert_eq!(
        report.backend_dir,
        paths.conf_dir.join("migrations").join("postgres")
    );
    assert_eq!(report.database_type, crate::DatabaseType::Postgres);
}
