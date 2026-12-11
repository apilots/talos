use super::*;

#[tokio::test]
async fn create_retry_confirms_both_commits_without_changing_the_agent() {
    use talos_types::*;
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "agent-create-retry");
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".into();
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    let mut value = serde_json::to_value(&config).unwrap();
    value["logging"].as_object_mut().unwrap().remove("file");
    value["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    std::fs::write(config.source_path(), serde_json::to_vec(&value).unwrap()).unwrap();
    let runtime = build_application_runtime_with_migration_dir(config, &test_migrations_dir())
        .await
        .unwrap();
    let actor = talos_service::Actor::auth_disabled();
    let request = AgentCreateRequest {
        agent_ref: AgentRef {
            node_id: "embedded".into(),
            agent_id: "reviewer".into(),
        },
        name: " Reviewer ".into(),
        enabled: true,
        description: String::new(),
        instructions: "Review changes.".into(),
        provider_kind: AgentProviderKind::Kernel,
        avatar: AgentAvatar::Preset {
            shape: AgentAvatarShape::Orbit,
            color: AgentAvatarColor::Ink,
        },
        model_selection: None,
    };
    let first = runtime
        .service
        .create_agent(&actor, request.clone())
        .await
        .unwrap();
    let replay = runtime
        .service
        .create_agent(&actor, request.clone())
        .await
        .unwrap();
    assert_eq!(first, replay);
    let mut changed = request;
    changed.instructions = "Different instructions.".into();
    assert!(runtime
        .service
        .create_agent(&actor, changed)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    runtime.shutdown().await.unwrap();
    std::fs::remove_dir_all(workspace).unwrap();
}
