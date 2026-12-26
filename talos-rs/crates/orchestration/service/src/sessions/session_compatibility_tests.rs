use crate::test_support::service_fixture::*;
use talos_types::{AgentProviderKind, SessionGetRequest};

#[tokio::test]
async fn ordinary_and_agent_sessions_expose_explicit_provider_and_readonly_agent_binding() {
    let (service, store) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("user-1");
    let ordinary = service
        .create_session_record(
            &actor,
            create_session_params("ordinary-session", request_source(), None),
        )
        .await
        .unwrap();

    let mut acp = ordinary.clone();
    acp.id = "acp-session".into();
    acp.provider_kind = AgentProviderKind::Codex;
    store.insert_session_record(&acp).await.unwrap();

    for record in [&ordinary, &acp] {
        let loaded = service
            .get_session_with_options(
                &actor,
                SessionGetRequest {
                    passive: false,
                    session_id: record.id.clone(),
                },
            )
            .await
            .unwrap();
        assert_eq!(loaded.provider_kind, record.provider_kind);
        assert_eq!(loaded.bound_agent_id, None);
    }

    // Mutation responses keep persisted provider_kind.
    let patched = service
        .patch_session(
            &actor,
            &acp.id,
            SessionPatch {
                pinned: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(patched.provider_kind, AgentProviderKind::Codex);
    let reopened = service.get_session(&actor, &acp.id).await.unwrap();
    assert_eq!(reopened.provider_kind, AgentProviderKind::Codex);

    for (record, other_provider) in [
        (&ordinary, AgentProviderKind::Codex),
        (&acp, AgentProviderKind::Kernel),
    ] {
        let mut request = start_turn_request(&record.id, "must not change provider");
        request.provider_kind = Some(other_provider);
        let error = service
            .start_turn(&actor, request_source(), request, None)
            .await
            .unwrap_err();
        assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
        assert!(error
            .to_string()
            .contains("Session providerKind binding is immutable"));
    }

    let list = service
        .list_sessions(&actor, SessionListRequest::default())
        .await
        .unwrap();
    assert_eq!(list.sessions.len(), 2);
}

#[tokio::test]
async fn ordinary_creation_model_list_and_idempotency_enforce_a12_rules() {
    use talos_types::AgentProviderKind;

    // 1. Ordinary Sessions work with zero user Agents; None providerKind is rejected.
    let (ordinary_service, _ordinary_store) =
        test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("member-user");
    let mut missing = start_turn_request("ordinary-missing-provider", "hi");
    missing.provider_kind = None;
    assert!(ordinary_service
        .start_turn(&actor, request_source(), missing, None)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));

    let mut req_a = start_turn_request("ordinary-zero-agents", "first");
    req_a.client_request_id = Some("idem-provider-key".into());
    let started = ordinary_service
        .start_turn(&actor, request_source(), req_a, None)
        .await
        .unwrap();
    let ordinary_info = ordinary_service
        .get_session(&actor, &started.session_id)
        .await
        .unwrap();
    assert_eq!(ordinary_info.provider_kind, AgentProviderKind::Kernel);
    assert_eq!(ordinary_info.bound_agent_id, None);

    // ModelListRequest mutual exclusion: providerKind + agentId together fails.
    assert!(ordinary_service
        .list_models(
            &actor,
            talos_types::ModelListRequest {
                node_id: None,
                provider_kind: Some(AgentProviderKind::Kernel),
                agent_id: Some("agent-a".into()),
                refresh: false,
            },
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));

    // Idempotency fingerprint rejects mismatched providerKind on replay.
    let mut replay_diff_provider = start_turn_request("ordinary-zero-agents", "first");
    replay_diff_provider.client_request_id = Some("idem-provider-key".into());
    replay_diff_provider.provider_kind = Some(AgentProviderKind::Codex);
    assert!(ordinary_service
        .start_turn(&actor, request_source(), replay_diff_provider, None)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn dedicated_agent_creation_and_retire_enforce_one_to_one_and_fail_closed() {
    use talos_storage::Storage;
    use talos_store::agent::AgentStore;
    use talos_types::AgentProviderKind;

    let actor = Actor::regular("member-user");
    let home = tempfile::tempdir().unwrap();
    let agent_session = "dedicated-agent-conv";
    let mut config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().into()));
    config.apply_derived_paths();
    config
        .agent
        .agents
        .push(talos_config::AgentDefinitionConfig {
            id: "agent-a".into(),
            name: "Agent A".into(),
            enabled: true,
            conversation_session_id: Some(agent_session.into()),
            workspace_scope: talos_config::AgentWorkspaceScope::Agent,
            ..Default::default()
        });
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    let mut raw = serde_json::to_value(&config).unwrap();
    raw["logging"].as_object_mut().unwrap().remove("file");
    raw["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    std::fs::write(config.source_path(), serde_json::to_vec(&raw).unwrap()).unwrap();
    let runtime =
        crate::test_support::turn::TestDefinitionsRuntime::open(home.path(), config.clone()).await;
    let storage = Arc::new(SqliteStorage::from_pool(
        talos_store::test_fixtures::pool(runtime.execution_store().as_ref()).clone(),
    ));
    let (service, _store) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        config,
        Some(runtime.environment()),
        storage.clone(),
    )
    .await;
    storage
        .execute(
            "INSERT OR IGNORE INTO agent_nodes(node_id,display_name,created_at,updated_at) VALUES('local','Local',0,0)",
            &[],
        )
        .await
        .unwrap();
    talos_store::agent::SqliteAgentStore::new(storage.clone())
        .observe(&[agent_protocol::AgentDefinitionObservation {
            agent_id: "agent-a".into(),
            conversation_session_id: Some(agent_session.into()),
            name: "Agent A".into(),
            enabled: true,
            provider_kind: AgentProviderKind::Kernel,
            provider_available: true,
            definition_revision: 1,
            system: false,
        }])
        .await
        .unwrap();

    // Passing Some(providerKind) on a reserved conversation_session_id is rejected.
    let mut reserved_attempt = start_turn_request(agent_session, "reject provider");
    reserved_attempt.node_id = Some(talos_types::LOCAL_COMPUTER_ID.into());
    assert!(service
        .start_turn(&actor, request_source(), reserved_attempt, None)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));

    // Passing project_id override is rejected before creating a session.
    let mut project_attempt = start_turn_request(agent_session, "reject project");
    project_attempt.provider_kind = None;
    project_attempt.node_id = Some(talos_types::LOCAL_COMPUTER_ID.into());
    project_attempt.project_id = Some("proj-1".into());
    assert!(service
        .start_turn(&actor, request_source(), project_attempt, None)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));

    // Valid dedicated Agent creation derives providerKind=Kernel and boundAgentId=Some("agent-a").
    let mut valid_agent = start_turn_request(agent_session, "hello agent");
    valid_agent.provider_kind = None;
    valid_agent.node_id = Some(talos_types::LOCAL_COMPUTER_ID.into());
    let agent_started = service
        .start_turn(&actor, request_source(), valid_agent, None)
        .await
        .unwrap();
    let agent_info = service
        .get_session(&actor, &agent_started.session_id)
        .await
        .unwrap();
    assert_eq!(agent_info.provider_kind, AgentProviderKind::Kernel);
    assert_eq!(agent_info.bound_agent_id.as_deref(), Some("agent-a"));

    // Retiring the Agent keeps history readable, rejects new Turns explicitly without fallback.
    storage
        .execute(
            "UPDATE agents SET retired = 1 WHERE agent_id = 'agent-a'",
            &[],
        )
        .await
        .unwrap();
    let mut retired_follow_up = start_turn_request(agent_session, "after retire");
    retired_follow_up.provider_kind = None;
    assert!(service
        .start_turn(&actor, request_source(), retired_follow_up, None)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));

    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn fork_enforces_ordinary_primary_only_and_idempotent_replay_after_parent_deletion() {
    use talos_storage::Storage;
    use talos_store::agent::AgentStore;
    use talos_types::{AgentProviderKind, SessionForkRequest};

    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    let (service, store) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        configured_test_config(),
        None,
        storage.clone(),
    )
    .await;
    let actor = Actor::regular("member-user");

    // 1. Seed ordinary primary with a completed turn and fork it.
    let ordinary_id = "fork-ordinary-src";
    let started = service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request(ordinary_id, "turn 1"),
            None,
        )
        .await
        .unwrap();
    let turn_id = started.turn_id;
    service
        .interrupt_turn(
            &actor,
            talos_agent_api::InterruptTurnRequest {
                identity: talos_agent_api::AgentTurnRef::new(ordinary_id, &turn_id),
            },
        )
        .await
        .unwrap();
    let settled = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM execution_events WHERE session_id = ? AND turn_id = ? AND json_extract(settlement_json, '$.type') = 'finished'",
            )
            .bind(ordinary_id)
            .bind(turn_id.as_str())
            .fetch_one(storage.pool())
            .await
            .unwrap();
            if count > 0
                && service
                    .get_active_turn(&actor, ordinary_id)
                    .await
                    .unwrap()
                    .active_turn
                    .is_none()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
    })
    .await;
    assert!(settled.is_ok(), "ordinary turn should settle before fork");
    let forked = service
        .fork_session(
            &actor,
            SessionForkRequest {
                session_id: ordinary_id.into(),
                at_turn_id: turn_id.clone(),
                request_id: "fork-req-1".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(forked.provider_kind, AgentProviderKind::Kernel);
    assert_eq!(forked.bound_agent_id, None);
    assert_ne!(forked.id, ordinary_id);

    // Conflicting boundary on same request_id is rejected.
    assert!(service
        .fork_session(
            &actor,
            SessionForkRequest {
                session_id: ordinary_id.into(),
                at_turn_id: "different-turn".into(),
                request_id: "fork-req-1".into(),
            },
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));

    // Delete parent, then replay same request_id -> returns exact same forked child.
    service.delete_session(&actor, ordinary_id).await.unwrap();
    let replayed = service
        .fork_session(
            &actor,
            SessionForkRequest {
                session_id: ordinary_id.into(),
                at_turn_id: turn_id,
                request_id: "fork-req-1".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(replayed.id, forked.id);

    // 2. Reject Fork for dedicated Agent primary (active AND retired) and subagent child before creating any child row.
    let agent_id = "fork-agent-primary";
    let mut agent_rec = crate::test_support::test_session_record(agent_id);
    agent_rec.user_id = actor.user_id.clone();
    store.insert_session_record(&agent_rec).await.unwrap();
    storage
        .execute(
            "INSERT OR IGNORE INTO agent_nodes(node_id,display_name,created_at,updated_at) VALUES('local','Local',0,0)",
            &[],
        )
        .await
        .unwrap();
    talos_store::agent::SqliteAgentStore::new(storage.clone())
        .observe(&[agent_protocol::AgentDefinitionObservation {
            agent_id: "agent-fork".into(),
            conversation_session_id: Some(agent_id.into()),
            name: "Fork Agent".into(),
            enabled: true,
            provider_kind: AgentProviderKind::Kernel,
            provider_available: true,
            definition_revision: 1,
            system: false,
        }])
        .await
        .unwrap();

    for retired in [0, 1] {
        storage
            .execute(
                &format!("UPDATE agents SET retired = {retired} WHERE agent_id = 'agent-fork'"),
                &[],
            )
            .await
            .unwrap();
        assert!(service
            .fork_session(
                &actor,
                SessionForkRequest {
                    session_id: agent_id.into(),
                    at_turn_id: "turn-1".into(),
                    request_id: format!("agent-fork-{retired}"),
                },
            )
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::InvalidRequest));
    }

    let child_id = "fork-subagent-child";
    let mut child_rec = crate::test_support::test_session_record(child_id);
    child_rec.user_id = actor.user_id.clone();
    child_rec.tree_root_session_id = Some(forked.id.clone());
    store.insert_session_record(&child_rec).await.unwrap();
    assert!(service
        .fork_session(
            &actor,
            SessionForkRequest {
                session_id: child_id.into(),
                at_turn_id: "turn-1".into(),
                request_id: "subagent-fork-1".into(),
            },
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));

    // Only the ordinary forked child + agent_id + child_id exist (no partial fork children created).
    assert_eq!(
        store
            .list_session_records(&Default::default())
            .await
            .unwrap()
            .len(),
        3
    );
}

#[tokio::test]
async fn creating_session_uses_actor_user_id() {
    let (service, _) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let source = request_source();

    let session = service
        .create_session_record(
            &Actor::regular("member-user"),
            CreateSessionRequest {
                provider_kind: Some(talos_types::AgentProviderKind::Kernel),
                node_id: None,
                session_id: "session-created".to_string(),
                source,
                model_selection: None,
                user_permission_mode: None,
                project_id: None,
                current_directory: None,
            },
        )
        .await
        .expect("session should be created");

    assert_eq!(session.user_id, "member-user");
    assert_eq!(
        service
            .sessions
            .session_info(&session)
            .await
            .unwrap()
            .node_id,
        talos_types::LOCAL_COMPUTER_ID
    );
    let saved = service
        .sessions
        .load_record(&session.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.user_id, "member-user");
}
