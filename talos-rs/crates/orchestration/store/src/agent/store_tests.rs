use super::*;
use talos_storage::SqliteStorage;
use talos_types::{AgentDefinitionInfo, AgentProviderKind, LOCAL_COMPUTER_ID};

async fn store() -> (Arc<SqliteStorage>, SqliteAgentStore) {
    let storage = crate::in_memory_storage().await.unwrap();
    (storage.clone(), SqliteAgentStore::new(storage))
}
fn definition() -> AgentDefinitionInfo {
    AgentDefinitionInfo {
        conversation_session_id: None,
        agent_id: "reviewer".into(),
        name: "Reviewer".into(),
        enabled: true,
        description: "Review code".into(),
        provider_kind: AgentProviderKind::Kernel,
        provider_available: true,
        definition_revision: 1,
        system: false,
    }
}
fn observation(value: &AgentDefinitionInfo) -> agent_protocol::AgentDefinitionObservation {
    agent_protocol::AgentDefinitionObservation::from(value)
}

#[tokio::test]
async fn confirmed_removal_retires_inventory_and_preserves_binding() {
    let (storage, store) = store().await;
    store.observe(&[observation(&definition())]).await.unwrap();
    store.observe(&[]).await.unwrap();
    let page = store
        .query_catalog(AgentCatalogParams::default())
        .await
        .unwrap();
    assert!(page.is_empty());
    let retired: i64 =
        sqlx::query_scalar("SELECT retired FROM agents WHERE agent_id='reviewer' AND pending=0")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(retired, 1);
}

#[tokio::test]
async fn catalog_filters_by_agent_id() {
    let (_storage, store) = store().await;
    let mut first = definition();
    first.agent_id = "alpha".into();
    let mut second = definition();
    second.agent_id = "beta".into();
    second.name = "Beta".into();
    store
        .observe(&[observation(&first), observation(&second)])
        .await
        .unwrap();
    let page = store
        .query_catalog(AgentCatalogParams::default())
        .await
        .unwrap();
    assert_eq!(page.len(), 2);
    assert!(page.iter().all(|(node, _)| node == LOCAL_COMPUTER_ID));
    assert_eq!(page[0].1.agent_id, "alpha");
    assert_eq!(page[1].1.agent_id, "beta");

    let single = store
        .query_catalog(AgentCatalogParams {
            agent_id: Some("beta".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].1.agent_id, "beta");
}

#[tokio::test]
async fn unified_single_row_preserves_presentation_across_observations_and_computes_activity() {
    let (storage, store) = store().await;
    let target = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "reviewer".into(),
    };
    let mut def = definition();
    def.conversation_session_id = Some("conv-1".into());
    let obs = observation(&def);
    let initial = agent_protocol::AgentPresentation {
        shape: "orbit".into(),
        color: "blue".into(),
        file_id: String::new(),
        model_selection: None,
        revision: 0,
        created_at: 0,
        updated_at: 0,
    };
    let created = store
        .save_agent(&target, "alice", &obs, &initial)
        .await
        .unwrap();
    assert_eq!(created.revision, 1);

    let updated_presentation = agent_protocol::AgentPresentation {
        shape: "hex".into(),
        color: "mint".into(),
        file_id: String::new(),
        model_selection: None,
        revision: created.revision,
        created_at: created.created_at,
        updated_at: created.updated_at,
    };
    let saved = store
        .save_agent_presentation("reviewer", "alice", &updated_presentation)
        .await
        .unwrap();
    assert_eq!(saved.revision, 2);

    // Re-observing the definition must preserve presentation and keep strictly 1 row.
    store.observe(std::slice::from_ref(&obs)).await.unwrap();
    let row_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM agents WHERE agent_id='reviewer' AND pending=0")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(row_count, 1);

    let alice_read = store
        .read_agent_presentation("reviewer", "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(alice_read.revision, 2);
    assert_eq!(alice_read.shape, "hex");
    assert!(store
        .read_agent_presentation("reviewer", "bob")
        .await
        .unwrap()
        .is_none());

    // Conflict when bob or stale revision tries to update.
    assert!(store
        .save_agent_presentation("reviewer", "bob", &updated_presentation)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    // Seed session activity for alice and verify single-query catalog join.
    storage
        .execute(
            "INSERT INTO sessions(session_key,user_id,provider_kind,initial_statistics)
             VALUES('conv-1','alice','kernel','{\"last_activity\":45000}')",
            &[],
        )
        .await
        .unwrap();
    let catalog = store
        .list_agent_catalog_with_activity(AgentCatalogParams::default(), "alice")
        .await
        .unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].activity, Some(45000));
    assert_eq!(catalog[0].presentation.as_ref().unwrap().revision, 2);

    let bob_catalog = store
        .list_agent_catalog_with_activity(AgentCatalogParams::default(), "bob")
        .await
        .unwrap();
    assert_eq!(bob_catalog.len(), 1);
    assert_eq!(bob_catalog[0].activity, None);
    assert!(bob_catalog[0].presentation.is_none());

    // Retire and recreate with the same agent_id on the single row.
    store.retire_definition(&target).await.unwrap();
    assert!(store
        .read_agent_presentation("reviewer", "alice")
        .await
        .unwrap()
        .is_none());
    let recreated = store
        .save_agent(&target, "bob", &obs, &initial)
        .await
        .unwrap();
    assert_eq!(recreated.revision, 1);
    let row_count_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM agents WHERE agent_id='reviewer' AND pending=0")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(row_count_after, 1);
}

#[tokio::test]
async fn reobserving_retired_agent_preserves_presentation_while_explicit_delete_clears_it() {
    let (_storage, store) = store().await;
    let target = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "reviewer".into(),
    };
    let obs = observation(&definition());
    let model_selection = talos_types::ModelSelection {
        model_ref: talos_types::ModelRef {
            provider: "anthropic".into(),
            id: "claude-sonnet".into(),
        },
        reasoning_effort: None,
        agent_options: None,
    };
    let initial = agent_protocol::AgentPresentation {
        shape: "orbit".into(),
        color: "blue".into(),
        file_id: String::new(),
        model_selection: Some(model_selection.clone()),
        revision: 0,
        created_at: 0,
        updated_at: 0,
    };
    let created = store
        .save_agent(&target, "alice", &obs, &initial)
        .await
        .unwrap();
    assert_eq!(created.revision, 1);

    // An older snapshot omitting the agent retires it without deleting presentation.
    store.observe(&[]).await.unwrap();
    assert!(store
        .read_agent_presentation("reviewer", "alice")
        .await
        .unwrap()
        .is_none());

    // A fresh snapshot restores owner, avatar, model selection, and revision.
    store.observe(std::slice::from_ref(&obs)).await.unwrap();
    let restored = store
        .read_agent_presentation("reviewer", "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.shape, "orbit");
    assert_eq!(restored.color, "blue");
    assert_eq!(restored.model_selection, Some(model_selection));
    assert_eq!(restored.revision, 1);

    // Explicit deletion clears presentation so re-observing does not resurrect it.
    store.retire_definition(&target).await.unwrap();
    store.observe(&[obs]).await.unwrap();
    assert!(store
        .read_agent_presentation("reviewer", "alice")
        .await
        .unwrap()
        .is_none());
}

fn preset_presentation(revision: u64) -> agent_protocol::AgentPresentation {
    agent_protocol::AgentPresentation {
        shape: "orbit".into(),
        color: "blue".into(),
        file_id: String::new(),
        model_selection: None,
        revision,
        created_at: 0,
        updated_at: 0,
    }
}

fn def_with(id: &str, name: &str, conv: Option<&str>, system: bool) -> AgentDefinitionInfo {
    AgentDefinitionInfo {
        conversation_session_id: conv.map(str::to_owned),
        agent_id: id.into(),
        name: name.into(),
        enabled: true,
        description: String::new(),
        provider_kind: AgentProviderKind::Kernel,
        provider_available: true,
        definition_revision: 1,
        system,
    }
}

#[tokio::test]
async fn team_import_assigns_only_owned_non_system_agents_and_picks_earliest_leader() {
    let (storage, store) = store().await;
    // Seed an unowned agent, a system agent, an agent owned via fixed conversation,
    // and an agent with established owner user_id.
    let unowned = observation(&def_with("unowned", "Unowned", None, false));
    let system_agent = observation(&def_with("sys", "System", None, true));
    let conv_owned = observation(&def_with("conv-agent", "ConvAgent", Some("conv-a"), false));
    let direct_owned = observation(&def_with("direct-agent", "DirectAgent", None, false));
    store
        .observe(&[unowned, system_agent, conv_owned, direct_owned])
        .await
        .unwrap();

    // Give direct-agent an owner and later created_at; conv-agent earlier created_at via session.
    sqlx::query(
        "UPDATE agents SET user_id = 'alice', created_at = 200 WHERE agent_id = 'direct-agent'",
    )
    .execute(storage.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE agents SET created_at = 100 WHERE agent_id = 'conv-agent'")
        .execute(storage.pool())
        .await
        .unwrap();
    storage
        .execute(
            "INSERT INTO sessions(session_key, user_id, provider_kind) VALUES('conv-a', 'alice', 'kernel')",
            &[],
        )
        .await
        .unwrap();

    let teams = store.list_teams("alice").await.unwrap();
    assert_eq!(teams.len(), 1);
    assert_eq!(teams[0].name, DEFAULT_TEAM_NAME);
    assert!(teams[0].is_default);
    let default_id = teams[0].team_id.clone();

    let conv_m = store
        .read_agent_membership("conv-agent", "alice")
        .await
        .unwrap();
    assert_eq!(conv_m.team_id.as_deref(), Some(default_id.as_str()));
    assert_eq!(conv_m.role, Some(talos_types::AgentRole::Leader));

    let direct_m = store
        .read_agent_membership("direct-agent", "alice")
        .await
        .unwrap();
    assert_eq!(direct_m.team_id.as_deref(), Some(default_id.as_str()));
    assert_eq!(direct_m.role, Some(talos_types::AgentRole::Member));

    // Unowned and system agents must NOT be claimed.
    let unowned_m = store
        .read_agent_membership("unowned", "alice")
        .await
        .unwrap();
    assert!(unowned_m.team_id.is_none());
    let sys_m = store.read_agent_membership("sys", "alice").await.unwrap();
    assert!(sys_m.team_id.is_none());

    // Replay preserves existing roles.
    let teams_again = store.list_teams("alice").await.unwrap();
    assert_eq!(teams_again, teams);
}

#[tokio::test]
async fn team_leader_handoff_existing_and_new_and_delete_guard() {
    let (_storage, store) = store().await;
    let a_ref = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "alpha".into(),
    };
    let b_ref = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "beta".into(),
    };
    let successor = talos_types::AgentNewSuccessorSpec {
        agent_id: "gamma".into(),
        name: "Gamma".into(),
        description: String::new(),
        enabled: true,
        provider_kind: AgentProviderKind::Kernel,
        avatar: talos_types::AgentAvatar::Preset {
            shape: talos_types::AgentAvatarShape::Orbit,
            color: talos_types::AgentAvatarColor::Blue,
        },
        model_selection: None,
    };

    let a_saved = store
        .save_agent_with_team(
            &a_ref,
            "alice",
            &observation(&def_with("alpha", "Alpha", None, false)),
            &preset_presentation(0),
            None,
        )
        .await
        .unwrap();
    assert_eq!(a_saved.role, Some(talos_types::AgentRole::Leader));
    let team_id = a_saved.team_id.clone().unwrap();

    let b_saved = store
        .save_agent_with_team(
            &b_ref,
            "alice",
            &observation(&def_with("beta", "Beta", None, false)),
            &preset_presentation(0),
            Some(&team_id),
        )
        .await
        .unwrap();
    assert_eq!(b_saved.role, Some(talos_types::AgentRole::Member));

    // Leader with remaining members cannot be deleted.
    assert!(store
        .check_deletable("alpha", "alice")
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    // Member can be deleted.
    store.check_deletable("beta", "alice").await.unwrap();

    // Hand off leadership from alpha -> beta.
    let handoff = store
        .handoff_leader_to_existing(
            "alice",
            "alpha",
            a_saved.presentation.revision,
            "beta",
            b_saved.presentation.revision,
        )
        .await
        .unwrap();
    assert_eq!(handoff.team_id, team_id);
    assert_eq!(
        handoff.previous_leader.role,
        Some(talos_types::AgentRole::Member)
    );
    assert_eq!(
        handoff.new_leader.role,
        Some(talos_types::AgentRole::Leader)
    );

    // Idempotent replay with original revisions succeeds.
    let replay = store
        .handoff_leader_to_existing(
            "alice",
            "alpha",
            a_saved.presentation.revision,
            "beta",
            b_saved.presentation.revision,
        )
        .await
        .unwrap();
    assert_eq!(
        replay.new_leader.presentation.revision,
        handoff.new_leader.presentation.revision
    );

    // Stale competing handoff is rejected.
    assert!(store
        .handoff_leader_to_existing("alice", "beta", 0, "alpha", 0)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    // Hand off leadership from beta -> brand new agent gamma in one transaction.
    let new_handoff = store
        .handoff_leader_to_new(
            "alice",
            "beta",
            handoff.new_leader.presentation.revision,
            &successor,
            &observation(&def_with("gamma", "Gamma", Some("gamma-session"), false)),
            &preset_presentation(0),
        )
        .await
        .unwrap();
    assert_eq!(
        new_handoff.previous_leader.role,
        Some(talos_types::AgentRole::Member)
    );
    assert_eq!(
        new_handoff.new_leader.role,
        Some(talos_types::AgentRole::Leader)
    );
    assert_eq!(
        new_handoff.new_leader.team_id.as_deref(),
        Some(team_id.as_str())
    );

    // Now alpha and beta can be retired, leaving gamma as sole member -> deletable.
    store.retire_definition(&a_ref).await.unwrap();
    store.retire_definition(&b_ref).await.unwrap();
    store.check_deletable("gamma", "alice").await.unwrap();
}

#[tokio::test]
async fn team_move_requires_a_successor_and_preserves_one_leader() {
    let store = SqliteAgentStore::new(crate::in_memory_storage().await.unwrap());
    let team_b = store
        .create_team("alice", "team-b", "Research")
        .await
        .unwrap();
    let a_ref = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "alpha".into(),
    };
    let b_ref = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "beta".into(),
    };
    let a_saved = store
        .save_agent_with_team(
            &a_ref,
            "alice",
            &observation(&def_with("alpha", "Alpha", None, false)),
            &preset_presentation(0),
            None,
        )
        .await
        .unwrap();
    let team_a_id = a_saved.team_id.clone().unwrap();
    let b_saved = store
        .save_agent_with_team(
            &b_ref,
            "alice",
            &observation(&def_with("beta", "Beta", None, false)),
            &preset_presentation(0),
            Some(&team_a_id),
        )
        .await
        .unwrap();

    // Moving Leader without successor when members remain is rejected.
    assert!(store
        .move_agent_team(
            "alice",
            "alpha",
            a_saved.presentation.revision,
            &team_b.team_id,
            None,
            None,
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));

    let moved_away = store
        .move_agent_team(
            "alice",
            "alpha",
            a_saved.presentation.revision,
            &team_b.team_id,
            Some("beta"),
            Some(b_saved.presentation.revision),
        )
        .await
        .unwrap();
    assert_eq!(
        moved_away.agent.team_id.as_deref(),
        Some(team_b.team_id.as_str())
    );
    assert_eq!(moved_away.agent.role, Some(talos_types::AgentRole::Leader));
    assert_eq!(
        moved_away.new_source_leader.as_ref().and_then(|s| s.role),
        Some(talos_types::AgentRole::Leader)
    );

    // Move back to team_a: alpha joins as Member (beta is Leader).
    let moved_back = store
        .move_agent_team(
            "alice",
            "alpha",
            moved_away.agent.presentation.revision,
            &team_a_id,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        moved_back.agent.team_id.as_deref(),
        Some(team_a_id.as_str())
    );
    assert_eq!(moved_back.agent.role, Some(talos_types::AgentRole::Member));
}

#[tokio::test]
async fn agent_merge_preserves_work_and_routine_provenance_and_revalidates_conflicts() {
    use crate::work::{Action, Terminal};
    use talos_types::{AgentMergeRequest, SessionKind};
    let (storage, store) = store().await;
    let target = |id: &str| AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: id.into(),
    };
    let source = observation(&def_with("alpha", "Alpha", Some("a"), false));
    let mut next = observation(&def_with("beta", "Beta", Some("b"), false));
    next.provider_kind = AgentProviderKind::Codex;
    for row in [&source, &next] {
        store
            .save_agent(
                &target(&row.agent_id),
                "alice",
                row,
                &preset_presentation(0),
            )
            .await
            .unwrap();
    }
    for sql in [
        "INSERT INTO agent_work(work_id,owner_id,request_id,current_root,objective,updated_at) VALUES('job','alpha','request','root','review',1)",
        "INSERT INTO agent_work_roots VALUES('root','job','alpha')",
        "INSERT INTO sessions(session_key,provider_kind,user_id,kind,settings) VALUES('root','kernel','alice','work','{}'),('a','kernel','alice','primary','{}')",
        "INSERT INTO automation_sessions(session_id,owner,context_json,coordinator_id) VALUES('a','alice','{}','peer')",
        r#"INSERT INTO automation_definitions(id,session_id,kind,body,activation_turn_id,activation_call_id) VALUES('goal','a','goal','{"id":"goal","sessionId":"a","status":"paused","tokensUsed":22,"latestTurnId":"last"}','first','call')"#,
    ] {
        storage.execute(sql,&[]).await.unwrap();
    }
    let request = AgentMergeRequest {
        agent_ref: target("alpha"),
        expected_metadata_revision: 1,
        successor_agent_id: Some("beta".into()),
        expected_successor_revision: Some(1),
        new_successor: None,
        confirm: true,
    };
    let plan = store.plan_merge("alice", &request, "b").await.unwrap();
    assert_eq!(plan.preview.history_session_ids, vec!["a"]);
    assert_eq!(plan.preview.work_count, 1);
    assert_eq!(plan.preview.routine_count, 1);
    let mut primary = crate::test_support::test_session_record("b");
    primary.user_id = "alice".into();
    primary.provider_kind = AgentProviderKind::Codex;
    primary.session_kind = SessionKind::Primary;
    primary.bound_agent_id = Some("beta".into());
    let context = agent_protocol::AgentContext {
        session: agent_protocol::AgentSessionContext::from_saved_ids(
            primary.session_kind,
            primary.provider_kind,
            primary.bound_agent_id.clone(),
            primary.id.clone(),
            primary.workspace_id.clone(),
            primary.user_id.clone(),
        ),
        tree_identity: talos_types::SessionTreeIdentity::Primary,
        history_cursor: None,
        turn_id: String::new(),
        project_id: None,
        working_directory: None,
        environment: None,
        model: None,
        model_selection: talos_types::ModelSelection::without_reasoning(talos_types::ModelRef {
            provider: "test".into(),
            id: "model".into(),
        }),
        permission_mode: None,
    };
    let commit = || MergeCommit {
        plan: plan.clone(),
        source_revision: 1,
        new_agent: None,
        primary: primary.clone(),
        automation: Some((context.clone(), "peer".into())),
    };
    storage.execute("INSERT INTO automation_sessions(session_id,owner,context_json,coordinator_id) VALUES('b','alice','{}','peer')",&[]).await.unwrap();
    storage.execute(r#"INSERT INTO automation_definitions(id,session_id,kind,body) VALUES('loop','b','loop','{"id":"loop","sessionId":"b","status":"active"}')"#,&[]).await.unwrap();
    assert!(!store
        .plan_merge("alice", &request, "b")
        .await
        .unwrap()
        .preview
        .conflicts
        .is_empty());
    assert!(store
        .commit_merge("alice", &request, commit())
        .await
        .is_err());
    assert!(store.merge_cleanup().await.unwrap().is_empty());
    storage
        .execute("DELETE FROM automation_definitions WHERE id='loop'", &[])
        .await
        .unwrap();
    // A mismatched automation binding must roll the entire transaction back.
    assert!(store
        .commit_merge("alice", &request, commit())
        .await
        .is_err());
    assert_eq!(
        store.plan_merge("alice", &request, "b").await.unwrap(),
        plan
    );
    // A previously executed Primary has a prepared workspace and definition.
    let mut prepared = context.clone();
    prepared.session.workspace.root = "/workspace".into();
    prepared.session.definition = Some(AgentDefinitionInfo {
        provider_kind: primary.provider_kind,
        ..def_with("beta", "Beta", Some("b"), false)
    });
    let prepared_json = serde_json::to_string(&prepared).unwrap();
    storage
        .execute(
            "UPDATE automation_sessions SET context_json=? WHERE session_id='b'",
            &[&prepared_json],
        )
        .await
        .unwrap();
    store
        .commit_merge("alice", &request, commit())
        .await
        .unwrap();
    assert!(storage
        .exists(
            "SELECT 1 FROM automation_sessions WHERE session_id='b' AND context_json=?",
            &[&prepared_json]
        )
        .await
        .unwrap());
    assert_eq!(store.merge_cleanup().await.unwrap().len(), 1);
    store.observe(&[source, next]).await.unwrap();
    assert_eq!(
        store
            .query_catalog(AgentCatalogParams::default())
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(storage.exists("SELECT 1 FROM agent_work w JOIN agent_work_roots r USING(work_id) WHERE owner_id='beta' AND current_root IS NULL AND r.agent_id='alpha'",&[]).await.unwrap());
    assert!(storage.exists("SELECT 1 FROM automation_definitions WHERE session_id='b' AND json_extract(body,'$.sessionId')='b' AND status='paused' AND json_extract(body,'$.tokensUsed')=22 AND json_extract(body,'$.latestTurnId') IS NULL AND activation_turn_id IS NULL",&[]).await.unwrap());
    assert!(storage.exists("SELECT 1 FROM inherited_routine_history WHERE session_id='a' AND activation_turn_id='first' AND latest_turn_id='last'",&[]).await.unwrap());
    assert_eq!(
        store.inherited_sessions("alice", "beta").await.unwrap(),
        vec!["a"]
    );
    assert!(store
        .inherited_sessions("bob", "beta")
        .await
        .unwrap()
        .is_empty());

    use crate::session::{SessionStore, SqliteSessionStore};
    let sessions = SqliteSessionStore::new(storage.clone()).await.unwrap();
    assert!(sessions.is_inherited_history("a").await.unwrap());
    assert!(!sessions.is_inherited_history("root").await.unwrap());

    // Replaying the first continuation must reserve only one successor root.
    let dir = tempfile::tempdir().unwrap();
    let journal = crate::test_fixtures::store_from_pool(
        &dir.path().join("execution.sqlite"),
        storage.pool().clone(),
    );
    let offset = sqlx::query_scalar(
        r#"INSERT INTO execution_events(session_id,generation,turn_id,sequence,settlement_json)
        VALUES('b',0,'resume',1,'{"type":"finished"}') RETURNING event_offset"#,
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();
    let fact = Terminal {
        session: "b",
        generation: 0,
        turn: "resume",
        offset,
        agent: "beta",
        request: "resume",
        at: 2,
    };
    for _ in 0..2 {
        journal
            .commit_agent_terminal(
                &fact,
                None,
                vec![Action::Continue {
                    file_ids: vec![],
                    work: "job".into(),
                    revision: 1,
                    objective: "follow up".into(),
                }],
            )
            .await
            .unwrap();
    }
    storage
        .execute(
            "UPDATE execution_events SET settled=1 WHERE turn_id='resume'",
            &[],
        )
        .await
        .unwrap();
    let jobs = journal.pending_agent_deliveries(None).await.unwrap();
    assert_eq!(jobs.len(), 1);
    let delivery = journal.agent_delivery(&jobs[0].1).await.unwrap().unwrap();
    assert_eq!(delivery.recipient, "beta");
    assert_eq!(delivery.work_id.as_deref(), Some("job"));
    assert_ne!(delivery.target_session, "root");
    assert!(storage.exists("SELECT count(*) FROM agent_session_roots WHERE kind='work'
        HAVING count(*)=2 AND sum(writable)=1 AND max(session_id=? AND agent_id='beta' AND writable)=1
        AND max(session_id='root' AND agent_id='alpha' AND NOT writable)=1",
        &[&delivery.target_session]).await.unwrap());
}
