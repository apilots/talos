use super::*;
use agent_protocol::AgentDefinitionObservation;
use talos_storage::Storage;
use talos_store::personal_agent::StorageAgentMetadataStore;
use talos_types::{AgentProviderKind, AgentRef};

#[tokio::test]
async fn session_projection_preserves_ordinary_wire_and_retired_personal_identity() {
    let storage = talos_store::in_memory_storage().await.unwrap();
    let service = crate::test_support::session_service(
        Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap()),
        Arc::new(StorageProjectStore::new(storage.clone()).await.unwrap()),
        config_with_model("anthropic", "default-model"),
    )
    .await;
    let session = service
        .create_session(create_session_params(source(), "custom-route", None))
        .await
        .unwrap();
    let ordinary = service.session_info(&session).await.unwrap();
    assert_eq!(ordinary.agent_id, None);
    assert!(serde_json::to_value(&ordinary)
        .unwrap()
        .get("agentId")
        .is_none());

    storage.execute("INSERT INTO agent_nodes(node_id,display_name,mode,created_at,updated_at) VALUES('embedded','Embedded','embedded',0,0)", &[]).await.unwrap();
    let catalog = StorageAgentMetadataStore::new(storage);
    let target = AgentRef {
        node_id: session.execution_node_id.clone(),
        agent_id: session.agent_id.clone(),
    };
    catalog
        .observe(
            &target.node_id,
            &[AgentDefinitionObservation {
                agent_id: target.agent_id.clone(),
                conversation_session_id: Some(session.id.clone()),
                name: "Personal Agent".into(),
                enabled: true,
                provider_kind: AgentProviderKind::Kernel,
                provider_available: true,
                definition_revision: 1,
                system: false,
            }],
        )
        .await
        .unwrap();
    catalog.retire_definition(&target).await.unwrap();

    let personal = service.session_info(&session).await.unwrap();
    assert_eq!(personal, ordinary);
    let listed = service
        .list_sessions(SessionQuery::default(), false)
        .await
        .unwrap();
    assert_eq!(
        listed,
        vec![talos_types::SessionListEntry {
            session: ordinary.clone(),
            has_active_turn: false
        }]
    );
    let listed_with_identity = service
        .list_sessions(SessionQuery::default(), true)
        .await
        .unwrap();
    let mut expected = ordinary;
    expected.agent_id = Some(target.agent_id);
    assert_eq!(
        listed_with_identity,
        vec![talos_types::SessionListEntry {
            session: expected,
            has_active_turn: false
        }]
    );
}

#[test]
fn ordinary_acp_selection_uses_the_bound_catalog_and_its_default() {
    use talos_config::ReasoningEffort;
    use talos_types::{ModelInfo, ModelListResponse, ReasoningReset};

    let model = |id: &str| {
        let mut config = talos_config::ProviderModelConfig::new(id);
        config.reasoning = true;
        config.reasoning_effort = ReasoningEffort::High;
        config.reasoning_efforts = Some(vec![ReasoningEffort::High]);
        let mut info = ModelInfo::from_provider_model("codex", config);
        info.reasoning_reset = Some(ReasoningReset::Required);
        info
    };
    let mut catalog =
        ModelListResponse::configured(&config_with_model("anthropic", "default-model"), None)
            .unwrap();
    catalog.models = vec![model("one"), model("two")];
    let selection = |id: &str, reasoning_effort| ModelSelection {
        model_ref: ModelRef {
            provider: "codex".into(),
            id: id.into(),
        },
        reasoning_effort,
        agent_options: Some(Default::default()),
    };
    catalog.default_model_selection = selection("one", Some(ReasoningEffort::High));
    let agent_id = AgentProviderKind::Codex.session_agent_id().unwrap();
    let resolve = |catalog, selection: &ModelSelection| {
        talos_types::ModelListResponse::resolve_catalog_selection(agent_id, catalog, selection)
    };
    assert!(resolve(
        catalog.clone(),
        &selection("two", Some(ReasoningEffort::High))
    )
    .is_ok());
    for bad in [
        selection("missing", Some(ReasoningEffort::High)),
        selection("two", Some(ReasoningEffort::Max)),
        selection("two", None),
    ] {
        assert!(resolve(catalog.clone(), &bad)
            .unwrap_err()
            .is_code(talos_error::ErrorCode::InvalidRequest));
    }

    catalog.models.clear();
    assert!(resolve(catalog.clone(), &catalog.default_model_selection).is_ok());
    assert!(resolve(catalog, &selection("two", Some(ReasoningEffort::High))).is_err());
}
