use super::*;

fn installed_providers() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;

    let bin = tempfile::tempdir().unwrap();
    for name in [
        "codex",
        "codex-acp",
        "claude",
        "claude-agent-acp",
        "pi",
        "pi-acp",
        "agy",
    ] {
        let file = bin.path().join(name);
        std::fs::write(
            &file,
            "#!/bin/sh\nprintf '%s\\n' \"$PATH\" >> \"$0.path\"\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    bin
}

#[tokio::test]
async fn tool_path_drives_provider_listing_creation_and_launch() {
    let home = tempfile::tempdir().unwrap();
    let bin = installed_providers();
    let execution =
        build_execution_runtime_with_path(home.path(), vec![bin.path().to_owned()]).await;
    let environment = execution.environment();
    let providers = environment.list_agent_providers(context()).await.unwrap();
    assert_eq!(providers.data.len(), 5);
    for provider in providers.data {
        assert!(provider.available, "{provider:?}");
    }
    let mut params = create();
    params.provider_kind = AgentProviderKind::Codex;
    assert!(
        execution
            .agent_definitions()
            .create_test_agent(params)
            .await
            .unwrap()
            .provider_available
    );
    // The fake adapter records its child PATH and exits before the ACP handshake.
    assert!(execution
        .environment()
        .list_models(
            context(),
            ModelListParams {
                agent_id: None,
                provider_kind: Some(AgentProviderKind::Codex),
                refresh: false,
                prewarm: None,
            },
        )
        .await
        .is_err());
    let path = std::fs::read_to_string(bin.path().join("codex-acp.path")).unwrap();
    assert_eq!(
        std::env::split_paths(path.trim_end()).next().as_deref(),
        Some(bin.path())
    );
    execution.shutdown().await.unwrap();
}

#[tokio::test]
async fn listing_prefetches_available_shared_catalogs_once_without_waiting_for_success() {
    let home = tempfile::tempdir().unwrap();
    let bin = installed_providers();
    let execution =
        build_execution_runtime_with_path(home.path(), vec![bin.path().to_owned()]).await;
    let tasks = talos_guard_task::GuardTasks::default();
    execution.agents.register_catalog_prefetch(&tasks).unwrap();
    let environment = execution.environment();
    let adapters = ["codex-acp", "claude-agent-acp", "pi-acp", "agy"]
        .map(|name| bin.path().join(format!("{name}.path")));
    assert!(environment
        .list_agent_providers(EnvironmentContext::default())
        .await
        .is_err());
    assert!(adapters.iter().all(|log| !log.exists()));
    for _ in 0..2 {
        let providers = environment.list_agent_providers(context()).await.unwrap();
        assert_eq!(providers.data.len(), 5);
    }
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while adapters.iter().any(|log| !log.exists()) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    tasks.shutdown().await.unwrap();
    for log in adapters {
        assert_eq!(
            std::fs::read_to_string(&log).unwrap().lines().count(),
            1,
            "{log:?}"
        );
    }
    execution.shutdown().await.unwrap();
}
