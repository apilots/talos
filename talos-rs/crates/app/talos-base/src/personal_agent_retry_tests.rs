use super::*;

#[tokio::test]
async fn management_retries_confirm_commits_without_overwriting_stale_changes() {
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
    let avatar = runtime
        .service
        .files
        .upload(
            &actor,
            FileUploadRequest {
                filename: "avatar.png".into(),
                scope: FileScope::Personal,
                tags: vec![],
                metadata: Default::default(),
            },
            Box::pin(futures_util::stream::iter([Ok(bytes::Bytes::from_static(
                b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
            ))])),
        )
        .await
        .unwrap()
        .file;
    let request = AgentCreateRequest {
        agent_ref: AgentRef {
            node_id: "embedded".into(),
            agent_id: "reviewer".into(),
        },
        name: " Reviewer ".into(),
        enabled: true,
        description: String::new(),
        provider_kind: AgentProviderKind::Kernel,
        avatar: AgentAvatar::Image {
            file_id: avatar.file_id,
        },
        model_selection: None,
    };
    // A rejected create must leave the same name available to a different Agent ID.
    let providers = runtime
        .service
        .list_agent_providers(
            &actor,
            GetNodeRequest {
                node_id: request.agent_ref.node_id.clone(),
            },
        )
        .await
        .unwrap();
    if let Some(omitted) = providers.data.iter().find(|provider| !provider.available) {
        let mut unavailable = request.clone();
        unavailable.agent_ref.agent_id = "unavailable".into();
        unavailable.provider_kind = omitted.provider_kind;
        assert!(runtime
            .service
            .create_agent(&actor, unavailable)
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::ProviderUnavailable));
    }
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
    changed.description = "Different description.".into();
    assert!(runtime
        .service
        .create_agent(&actor, changed)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    let update = AgentUpdateRequest {
        agent_ref: first.summary.agent_ref.clone(),
        expected_definition_revision: first.definition.definition_revision,
        expected_metadata_revision: first
            .summary
            .metadata
            .as_ref()
            .map(|metadata| metadata.metadata_revision),
        name: "Updated reviewer".into(),
        enabled: true,
        description: "Updated role".into(),
        avatar: first.summary.metadata.as_ref().unwrap().avatar.clone(),
        model_selection: None,
    };
    let updated = runtime
        .service
        .update_agent(&actor, update.clone())
        .await
        .unwrap();
    assert_eq!(
        runtime
            .service
            .update_agent(&actor, update.clone())
            .await
            .unwrap(),
        updated
    );
    let mut stale = update;
    stale.description = "A different stale change".into();
    assert!(runtime
        .service
        .update_agent(&actor, stale)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    assert_eq!(
        runtime
            .service
            .read_agent(
                &actor,
                AgentReadRequest {
                    agent_ref: first.summary.agent_ref
                }
            )
            .await
            .unwrap(),
        updated
    );
    runtime.shutdown().await.unwrap();
    std::fs::remove_dir_all(workspace).unwrap();
}
