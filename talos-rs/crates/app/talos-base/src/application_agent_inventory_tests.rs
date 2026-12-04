use super::*;
use talos_error::ErrorCode;
use talos_service::Actor;
use talos_types::{
    AgentAvatar, AgentAvatarColor, AgentAvatarShape, AgentCreateRequest, AgentDeleteRequest,
    AgentListRequest, AgentProviderKind, AgentReadRequest, AgentRef, AgentUpdateRequest,
};

#[tokio::test]
async fn confirmed_agent_save_publishes_one_definition_and_recovers_after_metadata_failure() {
    let home = tempfile::tempdir().unwrap();
    let mut config =
        Config::default().with_runtime_paths(TalosPaths::from_home(home.path().into()));
    config.gateway.auth = false;
    config.llm.anthropic.api_key = None;
    config.storage.connection_string = ":memory:".into();
    fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    let mut source = serde_json::to_value(&config).unwrap();
    source["logging"].as_object_mut().unwrap().remove("file");
    source["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    fs::write(config.source_path(), serde_json::to_vec(&source).unwrap()).unwrap();
    let runtime = build_application_runtime_with_migration_dir(config, &test_migrations_dir())
        .await
        .unwrap();
    let storage = &runtime.host.stores.storage;
    // Exercise the synchronous save contract without the background snapshot
    // hiding an incorrect partial write or repairing missing sibling rows.
    let snapshot_task = runtime.host.agent_inventory.lock().await.take().unwrap();
    snapshot_task.abort();
    assert!(snapshot_task.await.unwrap_err().is_cancelled());
    let actor = Actor::auth_disabled();
    let avatar = |color| AgentAvatar::Preset {
        shape: AgentAvatarShape::Orbit,
        color,
    };
    let target = |agent_id: &str| AgentRef {
        node_id: "embedded".into(),
        agent_id: agent_id.into(),
    };
    for name in ["reviewer", "sibling"] {
        let saved = runtime
            .service
            .create_agent(
                &actor,
                AgentCreateRequest {
                    agent_ref: target(name),
                    name: name.into(),
                    enabled: true,
                    description: String::new(),
                    instructions: "Help the user with this task.".into(),
                    provider_kind: AgentProviderKind::Kernel,
                    avatar: avatar(AgentAvatarColor::Ink),
                    model_selection: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(saved.error, None);
    }
    let list = || {
        runtime
            .service
            .list_agents(&actor, AgentListRequest::default())
    };
    let before = list().await.unwrap();
    assert_eq!(before.data.len(), 2);
    storage
        .execute(
            "CREATE TRIGGER fail_agent_metadata BEFORE UPDATE ON agents
             WHEN NEW.agent_id='reviewer' BEGIN SELECT RAISE(ABORT,'Injected metadata failure'); END",
            &[],
        )
        .await
        .unwrap();
    let mut update = AgentUpdateRequest {
        agent_ref: target("reviewer"),
        expected_definition_revision: 1,
        name: "Senior Reviewer".into(),
        enabled: true,
        description: String::new(),
        instructions: "Check the evidence carefully.".into(),
        avatar: avatar(AgentAvatarColor::Blue),
        model_selection: None,
        expected_metadata_revision: Some(1),
    };
    let incomplete = runtime
        .service
        .update_agent(&actor, update.clone())
        .await
        .unwrap();
    assert_eq!(incomplete.error.unwrap().code, ErrorCode::InternalError);
    assert_eq!(incomplete.agent.definition.definition_revision, 2);
    assert_eq!(list().await.unwrap(), before);
    let reloaded = runtime
        .service
        .read_agent(
            &actor,
            AgentReadRequest {
                agent_ref: target("reviewer"),
            },
        )
        .await
        .unwrap();
    assert_eq!(reloaded.definition, incomplete.agent.definition);
    assert_eq!(reloaded.summary.metadata.unwrap().metadata_revision, 1);

    storage
        .execute("DROP TRIGGER fail_agent_metadata", &[])
        .await
        .unwrap();
    let saved = runtime
        .service
        .update_agent(&actor, update.clone())
        .await
        .unwrap();
    assert_eq!(saved.error, None);
    assert_eq!(saved.agent.definition.definition_revision, 2);
    let metadata = saved.agent.summary.metadata.unwrap();
    assert_eq!(metadata.metadata_revision, 2);
    assert_eq!(metadata.avatar, update.avatar);
    let mut catalog = list().await.unwrap().data;
    catalog.sort_by(|left, right| left.agent_ref.agent_id.cmp(&right.agent_ref.agent_id));
    assert_eq!(catalog[0].name, update.name);
    assert_eq!(catalog[0].metadata.as_ref(), Some(&metadata));
    assert_eq!(catalog[1].agent_ref, target("sibling"));

    let retry = runtime
        .service
        .update_agent(&actor, update.clone())
        .await
        .unwrap();
    assert_eq!(retry.error, None);
    assert_eq!(retry.agent.summary.metadata, Some(metadata));

    update.expected_definition_revision = 2;
    update.avatar = avatar(AgentAvatarColor::Coral);
    let conflict = runtime.service.update_agent(&actor, update).await.unwrap();
    assert_eq!(conflict.error.unwrap().code, ErrorCode::Conflict);
    let deleted = runtime
        .service
        .delete_agent(
            &actor,
            AgentDeleteRequest {
                agent_ref: target("sibling"),
                expected_definition_revision: 1,
            },
        )
        .await
        .unwrap();
    assert_eq!(deleted.error, None);
    assert_eq!(list().await.unwrap().data, vec![catalog.remove(0)]);
    runtime.shutdown().await.unwrap();
}
