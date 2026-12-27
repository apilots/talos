//! Team membership, succession, and archive ownership through the product API.
use super::*;

#[tokio::test]
async fn team_lifecycle_handoff_move_and_leader_delete_guard_work_end_to_end() {
    use talos_types::{
        AgentCreateRequest, AgentDeleteRequest, AgentLeaderHandoffRequest, AgentMoveTeamRequest,
        AgentNewSuccessorSpec, AgentRole, AgentTeamCreateRequest, AgentTeamListRequest,
    };

    let (_temp, runtime, _, mut service, storage) = catalog_runtime().await;
    let catalog = Arc::new(SqliteAgentStore::new(storage.clone()));
    let nodes = crate::NodeAccess::local(
        Arc::new(talos_store::node::SqliteNodeStore::new(&storage)),
        Default::default(),
    );
    service.nodes = nodes;
    service = service.with_agent_management(catalog);
    let alice = Actor::regular("alice").with_access_token("alice");
    let avatar = AgentAvatar::Preset {
        shape: AgentAvatarShape::Orbit,
        color: AgentAvatarColor::Blue,
    };

    // Default Talos team is created lazily for owner.
    let initial_teams = service
        .list_agent_teams(&alice, AgentTeamListRequest::default())
        .await
        .unwrap();
    assert_eq!(initial_teams.data.len(), 1);
    assert!(initial_teams.data[0].is_default);
    assert_eq!(initial_teams.data[0].name, "Talos");
    let default_team_id = initial_teams.data[0].team_id.clone();

    // Create a second team.
    let research_team = service
        .create_agent_team(
            &alice,
            AgentTeamCreateRequest {
                node_id: None,
                team_id: Some("team-research".into()),
                name: "Research".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(research_team.team_id, "team-research");
    assert_eq!(research_team.name, "Research");
    assert!(!research_team.is_default);

    // First agent in default team becomes Leader; second becomes Member.
    let alpha = service
        .create_agent(
            &alice,
            AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: talos_types::LOCAL_COMPUTER_ID.into(),
                    agent_id: "alpha".into(),
                },
                name: "Alpha".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: avatar.clone(),
                model_selection: None,
                team_id: Some(default_team_id.clone()),
            },
        )
        .await
        .unwrap();
    assert_eq!(alpha.summary.role, Some(AgentRole::Leader));
    assert_eq!(
        alpha.summary.team_id.as_deref(),
        Some(default_team_id.as_str())
    );

    let beta = service
        .create_agent(
            &alice,
            AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: talos_types::LOCAL_COMPUTER_ID.into(),
                    agent_id: "beta".into(),
                },
                name: "Beta".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: avatar.clone(),
                model_selection: None,
                team_id: Some(default_team_id.clone()),
            },
        )
        .await
        .unwrap();
    assert_eq!(beta.summary.role, Some(AgentRole::Member));

    // Attempting to delete Leader while beta remains fails before deleting definition.
    let delete_err = service
        .delete_agent(
            &alice,
            AgentDeleteRequest {
                agent_ref: alpha.summary.agent_ref.clone(),
                expected_definition_revision: alpha.definition.definition_revision,
            },
        )
        .await
        .unwrap_err();
    assert!(delete_err.is_code(talos_error::ErrorCode::Conflict));

    // Hand off leadership from alpha to beta.
    let handoff = service
        .handoff_agent_leader(
            &alice,
            AgentLeaderHandoffRequest {
                agent_ref: alpha.summary.agent_ref.clone(),
                expected_leader_revision: alpha
                    .summary
                    .metadata
                    .as_ref()
                    .unwrap()
                    .metadata_revision,
                successor_agent_id: Some("beta".into()),
                expected_successor_revision: Some(
                    beta.summary.metadata.as_ref().unwrap().metadata_revision,
                ),
                new_successor: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(handoff.previous_leader.role, Some(AgentRole::Member));
    assert_eq!(handoff.new_leader.role, Some(AgentRole::Leader));

    // Listing by team pins the new Leader (beta) first.
    let team_list = service
        .list_agents(
            &alice,
            AgentListRequest {
                team_id: Some(default_team_id.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(team_list.data.len(), 2);
    assert_eq!(team_list.data[0].agent_ref.agent_id, "beta");
    assert_eq!(team_list.data[0].role, Some(AgentRole::Leader));
    assert_eq!(team_list.data[1].agent_ref.agent_id, "alpha");
    assert_eq!(team_list.data[1].role, Some(AgentRole::Member));

    // Hand off leadership from beta to a brand new successor gamma.
    let succession = AgentLeaderHandoffRequest {
        agent_ref: handoff.new_leader.agent_ref.clone(),
        expected_leader_revision: handoff
            .new_leader
            .metadata
            .as_ref()
            .unwrap()
            .metadata_revision,
        successor_agent_id: None,
        expected_successor_revision: None,
        new_successor: Some(AgentNewSuccessorSpec {
            agent_id: "gamma".into(),
            name: "Gamma".into(),
            enabled: true,
            description: "New lead".into(),
            provider_kind: AgentProviderKind::Kernel,
            avatar: avatar.clone(),
            model_selection: None,
        }),
    };
    // Lose the publication acknowledgement and recover the same Primary on replay.
    sqlx::query(
        "CREATE TRIGGER interrupt_handoff BEFORE UPDATE OF merge_cleanup ON agents
         WHEN OLD.merge_cleanup IS NOT NULL AND NEW.merge_cleanup IS NULL
         BEGIN SELECT RAISE(ABORT, 'interrupted publication'); END",
    )
    .execute(storage.pool())
    .await
    .unwrap();
    assert!(service
        .handoff_agent_leader(&alice, succession.clone())
        .await
        .is_err());
    sqlx::query("DROP TRIGGER interrupt_handoff")
        .execute(storage.pool())
        .await
        .unwrap();
    let new_handoff = service
        .handoff_agent_leader(&alice, succession.clone())
        .await
        .unwrap();
    let replay = service
        .handoff_agent_leader(&alice, succession)
        .await
        .unwrap();
    assert_eq!(new_handoff, replay);
    let pending: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM agents WHERE pending=1 OR merge_cleanup IS NOT NULL",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(pending, 0);
    assert_eq!(new_handoff.new_leader.agent_ref.agent_id, "gamma");
    assert_eq!(new_handoff.new_leader.role, Some(AgentRole::Leader));
    assert_eq!(new_handoff.previous_leader.role, Some(AgentRole::Member));

    // Move gamma (Leader) to Research team while promoting beta back to Leader of default team.
    let moved = service
        .move_agent_team(
            &alice,
            AgentMoveTeamRequest {
                agent_ref: new_handoff.new_leader.agent_ref.clone(),
                expected_metadata_revision: new_handoff
                    .new_leader
                    .metadata
                    .as_ref()
                    .unwrap()
                    .metadata_revision,
                target_team_id: research_team.team_id.clone(),
                successor_agent_id: Some("beta".into()),
                expected_successor_revision: Some(
                    new_handoff
                        .previous_leader
                        .metadata
                        .as_ref()
                        .unwrap()
                        .metadata_revision,
                ),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        moved.agent.team_id.as_deref(),
        Some(research_team.team_id.as_str())
    );
    assert_eq!(moved.agent.role, Some(AgentRole::Leader));
    assert_eq!(
        moved
            .new_source_leader
            .as_ref()
            .map(|a| a.agent_ref.agent_id.as_str()),
        Some("beta")
    );

    // Filter by Research team returns only gamma.
    let research_list = service
        .list_agents(
            &alice,
            AgentListRequest {
                team_id: Some(research_team.team_id.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(research_list.data.len(), 1);
    assert_eq!(research_list.data[0].agent_ref.agent_id, "gamma");

    // Sole member gamma in Research can be deleted cleanly, leaving Research empty.
    service
        .delete_agent(
            &alice,
            AgentDeleteRequest {
                agent_ref: moved.agent.agent_ref.clone(),
                expected_definition_revision: moved.agent.definition_revision,
            },
        )
        .await
        .unwrap();

    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn agent_merge_reserves_both_primaries_and_replays_after_cleanup() {
    for provider in [AgentProviderKind::Kernel, AgentProviderKind::Codex] {
        merge_through_existing_agent(provider).await;
    }
}

async fn merge_through_existing_agent(provider: AgentProviderKind) {
    use talos_store::agent::AgentStore;
    use talos_types::{
        AgentCreateRequest, AgentMergeRequest, AgentNewSuccessorSpec, AgentReadRequest, AgentRole,
    };
    let (_home, runtime, _, mut service, storage) = catalog_runtime().await;
    service.nodes = crate::NodeAccess::local(
        Arc::new(talos_store::node::SqliteNodeStore::new(&storage)),
        Default::default(),
    );
    let catalog = Arc::new(SqliteAgentStore::new(storage.clone()));
    service = service.with_agent_management(catalog.clone());
    let actor = Actor::regular("alice").with_access_token("alice");
    let avatar = AgentAvatar::Preset {
        shape: AgentAvatarShape::Orbit,
        color: AgentAvatarColor::Blue,
    };
    let create = |id: &str| AgentCreateRequest {
        agent_ref: AgentRef {
            node_id: talos_types::LOCAL_COMPUTER_ID.into(),
            agent_id: id.into(),
        },
        name: id.into(),
        enabled: true,
        description: String::new(),
        provider_kind: AgentProviderKind::Kernel,
        avatar: avatar.clone(),
        model_selection: None,
        team_id: None,
    };
    let source = service.create_agent(&actor, create("alpha")).await.unwrap();
    let mut existing = create("beta");
    existing.provider_kind = provider;
    let target = service.create_agent(&actor, existing).await.unwrap();
    let mut request = AgentMergeRequest {
        agent_ref: source.summary.agent_ref.clone(),
        expected_metadata_revision: source.summary.metadata.unwrap().metadata_revision,
        successor_agent_id: Some("beta".into()),
        expected_successor_revision: Some(target.summary.metadata.unwrap().metadata_revision),
        new_successor: None,
        confirm: false,
    };
    // Even without a running Turn a detached request still owes its sender a result.
    sqlx::raw_sql(
        "INSERT INTO agent_decisions(source_offset,request_id) VALUES(1,'request');
         INSERT INTO agent_operations(operation_id,source_offset,sender,recipient,purpose,request_id,
            target_session,target_generation,revision,brief,state,created_at)
         VALUES('request',1,'alpha','beta','request','request','target',0,0,'Review','detached',1);"
    ).execute(storage.pool()).await.unwrap();
    assert!(!service
        .merge_agent(&actor, request.clone())
        .await
        .unwrap()
        .conflicts
        .is_empty());
    for state in ["detached", "pending", "admitted"] {
        sqlx::query("UPDATE agent_operations SET state=? WHERE operation_id='request'")
            .bind(state)
            .execute(storage.pool())
            .await
            .unwrap();
        let delete = talos_types::AgentDeleteRequest {
            agent_ref: target.summary.agent_ref.clone(),
            expected_definition_revision: target.definition.definition_revision,
        };
        assert!(service
            .delete_agent(&actor, delete)
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::Conflict));
    }
    sqlx::query("UPDATE agent_operations SET state='failed' WHERE operation_id='request'")
        .execute(storage.pool())
        .await
        .unwrap();
    let preview = service.merge_agent(&actor, request.clone()).await.unwrap();
    assert!(!preview.committed && preview.conflicts.is_empty());
    assert_eq!(preview.leader_agent_id, "beta");
    let target_session = target.definition.conversation_session_id.unwrap();
    let guard = service
        .turns
        .session_gate()
        .reserve_maintenance_ingress(&target_session)
        .unwrap();
    request.confirm = true;
    let blocked = service.merge_agent(&actor, request.clone()).await.unwrap();
    assert!(!blocked.committed && !blocked.conflicts.is_empty());
    drop(guard);
    let receipt = service.merge_agent(&actor, request.clone()).await.unwrap();
    assert!(receipt.committed);
    assert_eq!(
        receipt,
        service.merge_agent(&actor, request.clone()).await.unwrap()
    );
    request.successor_agent_id = Some("gamma".into());
    assert!(service
        .merge_agent(&actor, request)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    assert!(service.create_agent(&actor, create("alpha")).await.is_err());
    let beta = service
        .read_agent(
            &actor,
            AgentReadRequest {
                agent_ref: target.summary.agent_ref,
            },
        )
        .await
        .unwrap();
    assert_eq!(beta.summary.role, Some(AgentRole::Leader));
    let next = AgentMergeRequest {
        agent_ref: beta.summary.agent_ref.clone(),
        expected_metadata_revision: beta.summary.metadata.unwrap().metadata_revision,
        successor_agent_id: None,
        expected_successor_revision: None,
        new_successor: Some(AgentNewSuccessorSpec {
            agent_id: "gamma".into(),
            name: "Gamma".into(),
            enabled: true,
            description: String::new(),
            provider_kind: AgentProviderKind::Kernel,
            avatar: avatar.clone(),
            model_selection: None,
        }),
        confirm: true,
    };
    // Lose cleanup acknowledgement after publication, then retry through startup recovery.
    sqlx::query(
        "CREATE TRIGGER interrupt_cleanup BEFORE UPDATE OF merge_cleanup ON agents
        WHEN OLD.merge_cleanup IS NOT NULL AND NEW.merge_cleanup IS NULL
        BEGIN SELECT RAISE(ABORT, 'interrupted cleanup'); END",
    )
    .execute(storage.pool())
    .await
    .unwrap();
    assert!(service.merge_agent(&actor, next.clone()).await.is_err());
    assert_eq!(catalog.merge_cleanup().await.unwrap().len(), 1);
    sqlx::query("DROP TRIGGER interrupt_cleanup")
        .execute(storage.pool())
        .await
        .unwrap();
    service.refresh_local_agent_inventory().await.unwrap();
    assert!(catalog.merge_cleanup().await.unwrap().is_empty());
    let last = service.merge_agent(&actor, next.clone()).await.unwrap();
    assert!(last.committed);
    assert_eq!(last.history_session_ids, vec![target_session.clone()]);
    let gamma = service
        .read_agent(
            &actor,
            AgentReadRequest {
                agent_ref: create("gamma").agent_ref,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        gamma.inherited_session_ids,
        Some(vec![target_session.clone()])
    );
    let archived = service
        .sessions
        .load_record(&target_session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(archived.provider_kind, provider);
    assert_eq!(archived.bound_agent_id.as_deref(), Some("beta"));
    assert_eq!(gamma.definition.provider_kind, AgentProviderKind::Kernel);
    assert!(service
        .sessions
        .ensure_execution_supported(&target_session)
        .await
        .is_err());
    service
        .history_reader(&actor, &target_session)
        .await
        .unwrap();
    let remote = actor
        .clone()
        .with_request_origin(talos_auth::RequestOrigin::Remote);
    service
        .history_reader(&remote, &target_session)
        .await
        .unwrap();
    assert!(service
        .history_reader(&Actor::regular("bob"), &target_session)
        .await
        .is_err());
    service.refresh_local_agent_inventory().await.unwrap();
    assert_eq!(service.merge_agent(&actor, next).await.unwrap(), last);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn routine_creation_initializes_only_the_owners_reserved_primary() {
    use talos_store::node::NodeStore;
    use talos_types::{
        AgentCreateRequest, AutomationAction, AutomationRequest, GoalAction, SessionKind,
    };
    let (_home, runtime, _, _, _) = catalog_runtime().await;
    let storage = Arc::new(SqliteStorage::from_pool(
        talos_store::test_fixtures::pool(&runtime.store).clone(),
    ));
    let sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let nodes = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    nodes
        .upsert_local(talos_types::NodeStatus::Enabled, 1)
        .await
        .unwrap();
    let auth = Arc::new(TestAuthService);
    let projects = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let config = runtime.config.read().unwrap().clone();
    let service = TalosService::with_execution_capabilities(
        crate::NodeAccess::local(nodes, Default::default()),
        sessions.clone(),
        projects,
        Arc::new(TimelineEventService::new(sessions.clone())),
        config,
        auth.clone(),
        auth,
        runtime.capabilities(&uuid::Uuid::new_v4().to_string()),
    )
    .unwrap()
    .with_agent_management(Arc::new(SqliteAgentStore::new(storage)));
    service
        .install_session_automation(sessions.automation_store())
        .unwrap();
    let alice = Actor::regular("alice").with_access_token("alice");
    let agent = service
        .create_agent(
            &alice,
            AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: talos_types::LOCAL_COMPUTER_ID.into(),
                    agent_id: "first".into(),
                },
                name: "First".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: AgentAvatar::Preset {
                    shape: AgentAvatarShape::Orbit,
                    color: AgentAvatarColor::Blue,
                },
                model_selection: None,
                team_id: None,
            },
        )
        .await
        .unwrap();
    let session_id = agent.definition.conversation_session_id.unwrap();
    let request = AutomationRequest {
        session_id: session_id.clone(),
        action: AutomationAction::Goal {
            action: GoalAction::Create {
                objective: "Inspect".into(),
                token_budget: None,
            },
        },
    };
    let bob = Actor::regular("bob").with_access_token("bob");
    assert!(service
        .execute_automation(&bob, request.clone())
        .await
        .is_err());
    assert!(service
        .sessions
        .load_binding(&session_id)
        .await
        .unwrap()
        .is_none());
    service.execute_automation(&alice, request).await.unwrap();
    let session = service
        .sessions
        .load_record(&session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(session.session_kind, SessionKind::Primary);
    assert_eq!(session.bound_agent_id.as_deref(), Some("first"));
    assert_eq!(session.user_id, "alice");
    runtime.shutdown().await.unwrap();
}
