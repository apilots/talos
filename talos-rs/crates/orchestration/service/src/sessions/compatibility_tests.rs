use super::*;
use talos_store::agent::{AgentStore, SqliteAgentStore};
use talos_types::{AgentProviderKind, AgentRef, LOCAL_COMPUTER_ID};

#[tokio::test]
async fn session_projection_preserves_ordinary_wire_and_retired_personal_identity() {
    let storage = talos_store::in_memory_storage().await.unwrap();
    let (service, _dir) = crate::test_support::session_service(
        Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap()),
        Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap()),
        config_with_model("anthropic", "default-model"),
    )
    .await;
    let session = service
        .create_session(create_session_params(source(), "custom-route", None))
        .await
        .unwrap();
    let ordinary = service.session_info(&session).await.unwrap();
    assert_eq!(ordinary.provider_kind, AgentProviderKind::Kernel);
    assert_eq!(ordinary.bound_agent_id, None);
    assert!(serde_json::to_value(&ordinary)
        .unwrap()
        .get("boundAgentId")
        .is_none());

    let catalog = SqliteAgentStore::new(storage);
    let target = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "reviewer".into(),
    };
    let mut params = create_session_params(source(), &target.agent_id, None);
    params.session_id = Some("reviewer-primary".into());
    let definition = talos_types::AgentDefinitionInfo {
        description: String::new(),
        agent_id: target.agent_id.clone(),
        conversation_session_id: params.session_id.clone(),
        name: "Agent".into(),
        enabled: true,
        provider_kind: AgentProviderKind::Kernel,
        provider_available: true,
        definition_revision: 1,
        system: false,
    };
    catalog
        .seed_definitions(std::slice::from_ref(&definition))
        .await
        .unwrap();
    let session = service.create_session(params).await.unwrap();
    catalog
        .retire_definition(&definition, "user-1")
        .await
        .unwrap();

    let personal_record = service.load_record(&session.id).await.unwrap().unwrap();
    let personal = service.session_info(&personal_record).await.unwrap();
    assert_eq!(personal.bound_agent_id, Some(target.agent_id.clone()));
    let listed = service
        .list_sessions(SessionQuery {
            bound_agent_id: Some(target.agent_id),
            tree_scope: talos_store::session::SessionTreeScope::Primary,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        listed,
        vec![talos_types::SessionListEntry {
            session: personal,
            has_active_turn: false
        }]
    );
}

#[test]
fn ordinary_acp_selection_uses_the_bound_catalog_and_its_default() {
    use crate::sessions::SessionService;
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
    let resolve = |catalog, selection: &ModelSelection| {
        talos_types::ModelListResponse::resolve_catalog_selection(
            AgentProviderKind::Codex,
            catalog,
            selection,
        )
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

    // A saved Agent selection may predate discovery of the model's mandatory effort.
    let inherited = SessionService::inherited_selection(&catalog, selection("two", None));
    assert_eq!(inherited, selection("two", Some(ReasoningEffort::High)));
    assert!(resolve(catalog.clone(), &inherited).is_ok());
    let explicit = selection("two", Some(ReasoningEffort::Max));
    assert_eq!(
        SessionService::inherited_selection(&catalog, explicit.clone()),
        explicit
    );

    // An absent options map is not a Provider-managed choice, even with a matching ID.
    let foreign = ModelSelection::without_reasoning(inherited.model_ref);
    let foreign = SessionService::inherited_selection(&catalog, foreign);
    assert!(resolve(catalog.clone(), &foreign).is_err());

    catalog.models.clear();
    assert!(resolve(catalog.clone(), &catalog.default_model_selection).is_ok());
    assert!(resolve(catalog, &selection("two", Some(ReasoningEffort::High))).is_err());
}

pub(super) async fn dedicated_session(
    config: talos_types::TalosConfig,
) -> (
    crate::sessions::SessionService,
    Arc<SqliteProjectStore>,
    SessionRecord,
) {
    let storage = talos_store::in_memory_storage().await.unwrap();
    let sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let projects = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let service = leaked_session_service(sessions, projects.clone(), config).await;
    let mut request = create_session_params(source(), "agent-1", None);
    request.session_id = Some("dedicated-session".into());
    SqliteAgentStore::new(storage)
        .seed_definitions(&[talos_types::AgentDefinitionInfo {
            description: String::new(),
            agent_id: "agent-1".into(),
            conversation_session_id: request.session_id.clone(),
            name: "Agent".into(),
            enabled: true,
            provider_kind: AgentProviderKind::Kernel,
            provider_available: true,
            definition_revision: 1,
            system: false,
        }])
        .await
        .unwrap();
    let session = service.create_session(request).await.unwrap();
    assert_eq!(
        service
            .load_record(&session.id)
            .await
            .unwrap()
            .unwrap()
            .bound_agent_id,
        session.bound_agent_id
    );
    (service, projects, session)
}
