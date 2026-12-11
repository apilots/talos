use super::*;
use talos_types::{AgentPath, AgentTurnRef, SessionTreeIdentity};

async fn admit(harness: &dyn AgentHarness, params: AgentRunParams) {
    let execution = harness.start(params).await.unwrap();
    execution.admission.permit.consume().await.unwrap();
    let _outcome = execution.settlement.recv().await.unwrap();
}

#[tokio::test]
async fn personal_subagents_inherit_the_admitted_parent_scope_and_resume() {
    let home = tempfile::tempdir().unwrap();
    let worker = build_worker(home.path()).await;
    let definition = worker
        .agent_definitions()
        .create(context(), create())
        .await
        .unwrap();
    let harness = worker
        .agent_definitions()
        .harness(&definition.agent_id)
        .unwrap();
    let root = run(&worker, &definition.agent_id, "ignored");
    let root_id = root.context.session.session_id.clone();
    admit(harness.as_ref(), root.clone()).await;
    let parent = worker
        .execution_store()
        .session_scope(&root_id)
        .await
        .unwrap()
        .unwrap();

    worker
        .agent_definitions()
        .update(
            context(),
            AgentDefinitionUpdateParams {
                agent_id: definition.agent_id.clone(),
                expected_definition_revision: definition.definition_revision,
                name: "Updated".into(),
                enabled: true,
                description: String::new(),
                instructions: "New instructions".into(),
            },
        )
        .await
        .unwrap();
    let mut child = root.clone();
    child.context.session.session_id = "child-session".into();
    child.context.session.workspace.root = home.path().join("untrusted-root");
    child.context.tree_identity = SessionTreeIdentity::Subagent {
        parent: root.context.identity(),
        tree_root_session_id: root_id.clone(),
        path: AgentPath::root().join("child").unwrap(),
    };
    assert!(harness
        .read_session_execution_state(child.context.session.clone())
        .await
        .unwrap()
        .is_none());
    admit(harness.as_ref(), child.clone()).await;
    let saved = worker
        .execution_store()
        .session_scope("child-session")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.workspace, parent.workspace);
    assert_eq!(saved.definition, parent.definition);
    assert!(harness
        .read_session_execution_state(child.context.session.clone())
        .await
        .unwrap()
        .is_some());

    let mut nested = child.clone();
    nested.context.session.session_id = "nested-session".into();
    nested.context.tree_identity = SessionTreeIdentity::Subagent {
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
    worker.shutdown().await.unwrap();
}

#[tokio::test]
async fn personal_subagent_admission_keeps_the_fixed_root_and_owner_boundary() {
    let home = tempfile::tempdir().unwrap();
    let worker = build_worker(home.path()).await;
    let definition = worker
        .agent_definitions()
        .create(context(), create())
        .await
        .unwrap();
    let harness = worker
        .agent_definitions()
        .harness(&definition.agent_id)
        .unwrap();
    let root = run(&worker, &definition.agent_id, "ignored");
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
    assert!(worker
        .execution_store()
        .session_scope("child-session")
        .await
        .unwrap()
        .is_none());
    worker.shutdown().await.unwrap();
}

#[tokio::test]
async fn personal_subagent_fix_preserves_ordinary_admission_without_a_saved_parent() {
    let home = tempfile::tempdir().unwrap();
    let worker = build_worker(home.path()).await;
    let harness = worker.agent_definitions().harness("default").unwrap();
    let mut child = run(&worker, "default", "ordinary-child");
    child.context.working_directory = None;
    child.context.tree_identity = SessionTreeIdentity::Subagent {
        parent: AgentTurnRef::new("ordinary-root", "turn-parent"),
        tree_root_session_id: "ordinary-root".into(),
        path: AgentPath::root().join("child").unwrap(),
    };
    let state = harness
        .read_session_execution_state(child.context.session.clone())
        .await
        .unwrap()
        .unwrap();
    assert!(state.active_turn.is_none());
    admit(harness.as_ref(), child).await;
    worker.shutdown().await.unwrap();
}
