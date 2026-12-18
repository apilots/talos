use super::*;

#[tokio::test]
async fn list_returns_the_complete_deterministic_agent_tree() {
    let (services, parent, child, child_turn_id) = running_child_fixture().await;
    let grandchild = services
        .subagents
        .spawn(spawn_request(
            AgentCaller {
                session_id: child.session_id.clone(),
                turn_id: child_turn_id,
                agent_id: "reviewer".to_string(),
            },
            "analysis",
            "Inspect the API",
        ))
        .await
        .unwrap();
    let tree = services
        .subagents
        .list(ListSubagentsRequest { caller: parent })
        .await
        .unwrap();

    assert_eq!(tree.children.len(), 1);
    assert_eq!(tree.children[0].snapshot.subagent, child);
    assert_eq!(tree.children[0].children.len(), 1);
    assert_eq!(
        tree.children[0].children[0].snapshot.subagent,
        grandchild.subagent
    );
}

#[tokio::test]
async fn list_from_a_subagent_exposes_only_its_descendants() {
    let (services, parent, child, child_turn_id) = running_child_fixture().await;
    let grandchild = services
        .subagents
        .spawn(spawn_request(
            AgentCaller {
                session_id: child.session_id.clone(),
                turn_id: child_turn_id.clone(),
                agent_id: "reviewer".to_string(),
            },
            "analysis",
            "Inspect the API",
        ))
        .await
        .unwrap();
    let sibling = services
        .subagents
        .spawn(spawn_request(parent, "implementation", "Implement the API"))
        .await
        .unwrap();

    let tree = services
        .subagents
        .list(ListSubagentsRequest {
            caller: AgentCaller {
                session_id: child.session_id,
                turn_id: child_turn_id,
                agent_id: "reviewer".to_string(),
            },
        })
        .await
        .unwrap();

    assert_eq!(tree.children.len(), 1);
    assert_eq!(tree.children[0].snapshot.subagent, grandchild.subagent);
    assert_ne!(tree.children[0].snapshot.subagent, sibling.subagent);
}

#[tokio::test]
async fn list_rejects_an_agent_tree_beyond_the_response_limit() {
    let services = test_services().await;
    let parent = create_parent(&services).await;
    for index in 0..20 {
        let (child, turn_id) = create_running_child_named(
            &services,
            parent.clone(),
            &format!("response-child-{index}"),
        )
        .await;
        commit_agent_text(
            services.sessions.as_ref(),
            services.store.as_ref(),
            services.timeline.as_ref(),
            services.journal.as_ref(),
            &talos_agent_api::AgentTurnRef::new(&child.session_id, &turn_id),
            &format!("commentary-{index}"),
            AgentAssistantText {
                phase: AgentAssistantTextPhase::Commentary,
                text: "x".repeat(2 * 1024),
            },
        )
        .await;
    }

    let error = services
        .subagents
        .list(ListSubagentsRequest { caller: parent })
        .await
        .unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn session_page_lists_only_admitted_children_active_first_with_independent_history() {
    use talos_types::{SessionSubagentStatus as Status, SessionSubagentsRequest};
    let services = test_services().await;
    let parent = create_parent(&services).await;
    let root = services
        .sessions
        .load_record(&parent.session_id)
        .await
        .unwrap()
        .unwrap();
    let other = create_parent_named(&services, "other-parent", "other-turn").await;
    create_running_child_named(&services, other, "foreign").await;
    let (running, _) = create_running_child(&services, parent.clone()).await;
    let finished = services
        .subagents
        .spawn(spawn_request(parent.clone(), "done", "Finish"))
        .await
        .unwrap()
        .subagent;
    services
        .subagents
        .wait(wait_request(parent.clone(), &finished, 1000))
        .await
        .unwrap();
    let request = |cursor| SessionSubagentsRequest {
        session_id: parent.session_id.clone(),
        cursor,
        limit: Some(1),
    };
    let first = services
        .sessions
        .session_subagents(&root, request(None))
        .await
        .unwrap();
    assert_eq!(first.data.len(), 1);
    assert_eq!(first.data[0].subagent, running);
    assert_eq!(first.data[0].status, Status::Running);
    assert_eq!(first.data[0].model_selection.model_ref.id, "test-model");
    assert_eq!(first.next_cursor, Some(running.session_id));
    let second = services
        .sessions
        .session_subagents(&root, request(first.next_cursor))
        .await
        .unwrap();
    assert_eq!(second.data.len(), 1);
    assert_eq!(second.data[0].subagent, finished);
    assert_eq!(second.data[0].status, Status::Completed);
    let terminal = services
        .timeline
        .get_latest_terminal_event(&finished.session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(second.data[0].status_at, terminal.event.occurred_at);
    assert!(second.next_cursor.is_none());
    assert!(services
        .sessions
        .session_subagents(&root, request(Some("foreign".into())))
        .await
        .is_err());
}

#[tokio::test]
async fn legacy_directory_import_preserves_children_without_a_turn() {
    let services = test_services().await;
    let mut parent = create_parent(&services).await;
    let mut root = services
        .sessions
        .load_record(&parent.session_id)
        .await
        .unwrap()
        .unwrap();
    root.id = "legacy-root".into();
    parent.session_id = root.id.clone();
    services.store.insert_session_record(&root).await.unwrap();
    let child = create_child_session(&services, &parent, "pending-child").await;
    let scope = services
        .sessions
        .build_agent_session_context(&root)
        .await
        .unwrap();
    let page = services
        .sessions
        .session_subagents(
            &root,
            talos_types::SessionSubagentsRequest {
                session_id: root.id.clone(),
                cursor: None,
                limit: None,
            },
        )
        .await
        .unwrap();
    assert!(page.data.is_empty());
    let records = services
        .journal
        .child_sessions(&scope, &root.id, None, None)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].0.subagent.session_id, child.id);
    assert_eq!(records[0].0.subagent.parent, parent.turn_ref());
}
