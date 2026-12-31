use super::*;
use talos_types::{AgentPath, AgentTurnRef, SessionTreeIdentity};

#[tokio::test]
async fn personal_subagents_inherit_the_admitted_parent_scope_and_resume() {
    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    let (service, _, _) = execution.service().await;
    let actor = crate::Actor::regular("owner").with_access_token("owner");
    let request = crate::test_support::turn::agent_request("agent-id");
    let created = service.create_agent(&actor, request.clone()).await.unwrap();
    let definition = created.definition;
    let harness = execution
        .harnesses
        .harness(&talos_agent::ProviderInstanceKey::Agent(
            definition.agent_id.clone(),
        ))
        .unwrap();
    let mut root = run(&execution, Some(&definition.agent_id), "ignored");
    admit(harness.as_ref(), root.clone()).await;
    let mut denied = root.clone();
    denied.context.session.session_id = "primary-child".into();
    denied.context.tree_identity = SessionTreeIdentity::Subagent {
        side: None,
        parent: root.context.identity(),
        tree_root_session_id: root.context.session.session_id.clone(),
        path: AgentPath::root().join("child").unwrap(),
    };
    assert!(
        matches!(harness.start(denied).await, Err(e) if e.is_code(ErrorCode::PermissionDenied))
    );

    let journal = execution.execution_store();
    let pool = talos_store::test_fixtures::pool(&journal);
    sqlx::raw_sql(
        "INSERT INTO agent_work(work_id,owner_id,request_id,current_root,objective,updated_at)
             VALUES('job','agent-id','turn','work-root','Review',1);
         INSERT INTO agent_work_roots VALUES('work-root','job','agent-id');",
    )
    .execute(pool)
    .await
    .unwrap();
    root.context.session.session_kind = talos_types::SessionKind::Work;
    root.context.session.session_id = "work-root".into();
    let root_id = root.context.session.session_id.clone();
    admit(harness.as_ref(), root.clone()).await;
    let parent = execution
        .execution_store()
        .session_scope(&root_id)
        .await
        .unwrap()
        .unwrap();

    service
        .update_agent(
            &actor,
            talos_types::AgentUpdateRequest {
                agent_ref: request.agent_ref.clone(),
                expected_definition_revision: definition.definition_revision,
                expected_metadata_revision: created.summary.metadata.map(|m| m.metadata_revision),
                name: "Updated".into(),
                description: "Changed".into(),
                enabled: true,
                avatar: request.avatar,
                model_selection: None,
            },
        )
        .await
        .unwrap();
    let mut child = root.clone();
    child.context.session.session_id = "child-session".into();
    child.context.session.workspace.root = home.path().join("untrusted-root");
    child.context.tree_identity = SessionTreeIdentity::Subagent {
        side: None,
        parent: root.context.identity(),
        tree_root_session_id: root_id.clone(),
        path: AgentPath::root().join("child").unwrap(),
    };
    assert!(execution
        .execution_store()
        .execution_state(&child.context.session)
        .await
        .unwrap()
        .is_none());
    admit(harness.as_ref(), child.clone()).await;
    let saved = execution
        .execution_store()
        .session_scope("child-session")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.workspace, parent.workspace);
    assert_eq!(saved.definition, parent.definition);
    assert!(execution
        .execution_store()
        .execution_state(&saved)
        .await
        .unwrap()
        .is_some());

    let mut nested = child.clone();
    nested.context.session.session_id = "nested-session".into();
    nested.context.tree_identity = SessionTreeIdentity::Subagent {
        side: None,
        parent: child.context.identity(),
        tree_root_session_id: root_id,
        path: AgentPath::root()
            .join("child")
            .unwrap()
            .join("nested")
            .unwrap(),
    };
    admit(harness.as_ref(), nested).await;
    child.context.turn_id = "turn-2".into();
    child.input.turn_id = "turn-2".into();
    child.input.message_id = "message-2".into();
    admit(harness.as_ref(), child).await;
    execution.shutdown().await.unwrap();
}

#[tokio::test]
async fn personal_subagent_admission_keeps_the_fixed_root_and_owner_boundary() {
    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    let definition = execution
        .agent_definitions()
        .create_test_agent(create())
        .await
        .unwrap();
    let harness = execution
        .harnesses
        .harness(&talos_agent::ProviderInstanceKey::Agent(
            definition.agent_id.clone(),
        ))
        .unwrap();
    let root = run(&execution, Some(&definition.agent_id), "ignored");
    admit(harness.as_ref(), root.clone()).await;
    let mut child = root.clone();
    child.context.session.session_id = "child-session".into();
    assert!(harness
        .start(child.clone())
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::InvalidRequest));
    child.context.tree_identity = SessionTreeIdentity::Subagent {
        side: None,
        parent: AgentTurnRef::new("missing-parent", "turn-1"),
        tree_root_session_id: root.context.session.session_id.clone(),
        path: AgentPath::root().join("child").unwrap(),
    };
    assert!(harness
        .start(child.clone())
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::PermissionDenied));
    child.context.tree_identity = SessionTreeIdentity::Subagent {
        side: None,
        parent: root.context.identity(),
        tree_root_session_id: "another-root".into(),
        path: AgentPath::root().join("child").unwrap(),
    };
    assert!(harness
        .start(child.clone())
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::PermissionDenied));
    child.context.tree_identity = SessionTreeIdentity::Subagent {
        side: None,
        parent: root.context.identity(),
        tree_root_session_id: root.context.session.session_id.clone(),
        path: AgentPath::root().join("child").unwrap(),
    };
    child.context.session.workspace.user_id = "another-user".into();
    assert!(harness
        .start(child)
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::PermissionDenied));
    assert!(execution
        .execution_store()
        .session_scope("child-session")
        .await
        .unwrap()
        .is_none());
    execution.shutdown().await.unwrap();
}

#[tokio::test]
async fn personal_subagent_fix_preserves_ordinary_admission_without_a_saved_parent() {
    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    let harness = execution
        .harnesses
        .harness(&talos_agent::ProviderInstanceKey::Shared(
            AgentProviderKind::Kernel,
        ))
        .unwrap();
    let mut child = run(&execution, None, "ordinary-child");
    child.context.working_directory = None;
    child.context.tree_identity = SessionTreeIdentity::Subagent {
        side: None,
        parent: AgentTurnRef::new("ordinary-root", "turn-parent"),
        tree_root_session_id: "ordinary-root".into(),
        path: AgentPath::root().join("child").unwrap(),
    };
    assert!(execution
        .execution_store()
        .execution_state(&child.context.session)
        .await
        .unwrap()
        .is_none());
    // A fabricated root cannot supply tree authority.
    let attempt = harness.start(child.clone()).await.unwrap();
    assert!(attempt
        .admission
        .permit
        .consume()
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    let store = execution.execution_store();
    assert!(store
        .session_scope("ordinary-child")
        .await
        .unwrap()
        .is_none());

    // A legacy directory may contain an ordinary parent without a journal.
    // Import that topology under an admitted root, retaining the absent parent scope.
    let mut root = run(&execution, None, "root");
    root.context.working_directory = None;
    admit(harness.as_ref(), root.clone()).await;
    let path = AgentPath::root().join("parent").unwrap();
    let parent = AgentTurnRef::new("ordinary-root", "turn-parent");
    let child_path = path.join("child").unwrap();
    let entry = |id: &str, path, parent| agent_protocol::ChildSession {
        subagent: talos_types::SubagentRef {
            session_id: id.into(),
            path,
            parent,
        },
        provider_kind: AgentProviderKind::Kernel,
        bound_agent_id: None,
        model_selection: None,
        created_at: 1,
        last_activity: 1,
    };
    store
        .import_subagents(
            &root.context.session,
            None,
            vec![
                entry(&parent.session_id, path, root.context.identity()),
                entry("ordinary-child", child_path.clone(), parent.clone()),
            ],
            false,
        )
        .await
        .unwrap();
    assert!(store
        .session_scope(&parent.session_id)
        .await
        .unwrap()
        .is_none());
    child.context.tree_identity = SessionTreeIdentity::Subagent {
        side: None,
        parent,
        tree_root_session_id: root.context.session.session_id,
        path: child_path,
    };
    admit(harness.as_ref(), child).await;
    execution.shutdown().await.unwrap();
}
