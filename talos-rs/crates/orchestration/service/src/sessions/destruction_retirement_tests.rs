//! Tree deletion retires every source, including safe retry after partial cleanup.
use super::*;
async fn tree(fixture: &Fixture) -> Vec<Source> {
    let root = fixture.finished_source("tree-root").await;
    let mut child = fixture
        .service
        .sessions
        .load_record("tree-root")
        .await
        .unwrap()
        .unwrap();
    let child_ref = talos_types::SubagentRef {
        session_id: "tree-child".into(),
        parent: root.identity.clone(),
        path: "/root/child".parse().unwrap(),
    };
    fixture
        .journal
        .import_subagents(
            &root.scope,
            None,
            vec![agent_protocol::ChildSession {
                subagent: child_ref,
                provider_kind: child.provider_kind,
                bound_agent_id: child.bound_agent_id.clone(),
                model_selection: child.conf.model_selection.clone(),
                created_at: 1,
                last_activity: 1,
            }],
            true,
        )
        .await
        .unwrap();
    child.id = "tree-child".into();
    child.tree_root_session_id = Some(root.identity.session_id.clone());
    fixture.product.insert_session_record(&child).await.unwrap();
    let child_source = fixture
        .finished_turn_with_tree(
            "tree-child",
            "tree-child-turn",
            "tree-child-input",
            Some((
                "tree-root",
                talos_types::SubagentRef {
                    session_id: "tree-child".into(),
                    parent: root.identity.clone(),
                    path: "/root/child".parse().unwrap(),
                },
            )),
        )
        .await;
    fixture
        .journal
        .import_subagents(
            &root.scope,
            None,
            vec![agent_protocol::ChildSession {
                subagent: talos_types::SubagentRef {
                    session_id: "tree-grandchild".into(),
                    parent: child_source.identity.clone(),
                    path: "/root/child/grandchild".parse().unwrap(),
                },
                provider_kind: child.provider_kind,
                bound_agent_id: child.bound_agent_id.clone(),
                model_selection: child.conf.model_selection.clone(),
                created_at: 1,
                last_activity: 1,
            }],
            true,
        )
        .await
        .unwrap();
    child.id = "tree-grandchild".into();
    child.tree_root_session_id = Some(root.identity.session_id.clone());
    fixture.product.insert_session_record(&child).await.unwrap();
    let grandchild = fixture
        .finished_turn_with_tree(
            "tree-grandchild",
            "tree-grandchild-turn",
            "tree-grandchild-input",
            Some((
                "tree-root",
                talos_types::SubagentRef {
                    session_id: "tree-grandchild".into(),
                    parent: child_source.identity.clone(),
                    path: "/root/child/grandchild".parse().unwrap(),
                },
            )),
        )
        .await;
    vec![root, child_source, grandchild]
}

async fn assert_tree_removed(fixture: &Fixture, sources: &[Source]) {
    for source in sources {
        fixture.assert_source_removed(source, true).await;
        assert!(fixture
            .product
            .get_session_record(&source.identity.session_id)
            .await
            .unwrap()
            .is_none());
        assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));
    }
}

#[tokio::test]
async fn deleting_root_retires_parent_child_and_grandchild_payloads_and_checkpoints() {
    let fixture = Fixture::new().await;
    let sources = tree(&fixture).await;
    assert!(fixture
        .service
        .delete_session(&fixture.actor, "tree-root")
        .await
        .unwrap());
    assert_tree_removed(&fixture, &sources).await;
    for source in &sources {
        fixture
            .service
            .turns
            .reconcile_execution_events(&source.identity.session_id)
            .await
            .unwrap();
        assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));
    }
}

#[tokio::test]
async fn partial_retirement_keeps_product_tree_and_retries_already_retired_sibling() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fixture = Fixture::with_storage_and_mode(
        Arc::new(SqliteStorage::new(":memory:").await.unwrap()),
        TestAgentExecutionMode::ClearFailsOnSecondCall(calls.clone()),
    )
    .await;
    let sources = tree(&fixture).await;
    for source in &sources {
        fixture.project(source).await;
    }
    fixture
        .service
        .delete_session(&fixture.actor, "tree-root")
        .await
        .expect_err("partial execution retirement must retain the product tree");
    let mut retired = 0;
    for source in &sources {
        let is_retired = fixture
            .journal
            .is_retired(&source.identity.session_id)
            .await
            .unwrap();
        retired += usize::from(is_retired);
        assert!(fixture
            .product
            .get_session_record(&source.identity.session_id)
            .await
            .unwrap()
            .is_some());
        // Execution resets its cursor atomically with retirement. Only the
        // Server bindings must remain intact until the entire tree succeeds.
        let cursor = fixture
            .service
            .events
            .event_service()
            .delivery_cursor(&source.identity.session_id)
            .await
            .unwrap();
        assert_eq!(cursor.is_some(), !is_retired);
        if is_retired {
            fixture.assert_source_removed(source, true).await;
            assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));
        }
    }
    assert_eq!(retired, 1);
    assert!(fixture
        .service
        .delete_session(&fixture.actor, "tree-root")
        .await
        .unwrap());
    assert_tree_removed(&fixture, &sources).await;
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        4,
        "retry must skip Provider clear for the already retired Session"
    );
}

#[tokio::test]
async fn clear_retries_failed_execution_transaction_without_rebilling() {
    let fixture = Fixture::new().await;
    let source = fixture.finished_source("clear-commit-failure").await;
    fixture.project(&source).await;
    let projected = fixture
        .service
        .events
        .event_service()
        .delivery_cursor(&source.identity.session_id)
        .await
        .unwrap();
    assert!(projected.is_some());
    sqlx::query("CREATE TRIGGER reject_product_clear BEFORE UPDATE OF generation ON sessions WHEN OLD.session_key='clear-commit-failure' AND NEW.generation<>OLD.generation BEGIN SELECT RAISE(FAIL,'product-clear-unavailable'); END")
        .execute(talos_store::test_fixtures::pool(&fixture.journal)).await.unwrap();
    fixture
        .service
        .clear_session(&fixture.actor, &source.identity.session_id)
        .await
        .expect_err("the failed execution transaction must preserve its old generation");
    assert!(fixture
        .journal
        .checkpoint(&source.identity)
        .await
        .unwrap()
        .is_some());
    assert_eq!(
        fixture
            .service
            .events
            .event_service()
            .delivery_cursor(&source.identity.session_id)
            .await
            .unwrap(),
        projected
    );
    assert_eq!(
        fixture
            .service
            .events
            .event_service()
            .history_generation(&source.identity.session_id)
            .await
            .unwrap()
            .unwrap(),
        0
    );
    assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));
    assert!(fixture
        .service
        .events
        .event_service()
        .pending_settlements(&source.identity.session_id)
        .await
        .unwrap()
        .is_empty());
    sqlx::query("DROP TRIGGER reject_product_clear")
        .execute(talos_store::test_fixtures::pool(&fixture.journal))
        .await
        .unwrap();
    let cleared = fixture
        .service
        .clear_session(&fixture.actor, &source.identity.session_id)
        .await
        .unwrap();
    let current = fixture
        .service
        .get_session(&fixture.actor, &source.identity.session_id)
        .await
        .unwrap();
    let page = fixture
        .service
        .list_sessions(&fixture.actor, Default::default())
        .await
        .unwrap();
    assert_eq!(current.last_activity, cleared.last_activity);
    assert_eq!(
        page.sessions[0].session.last_activity,
        cleared.last_activity
    );
    assert!(cleared.last_activity >= cleared.created_at);
    fixture.assert_source_removed(&source, false).await;
    assert_eq!(
        fixture
            .service
            .events
            .event_service()
            .history_generation(&source.identity.session_id)
            .await
            .unwrap()
            .unwrap(),
        1
    );
    fixture
        .service
        .turns
        .reconcile_execution_events(&source.identity.session_id)
        .await
        .unwrap();
    assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));
}

#[tokio::test]
async fn failed_clear_then_failed_delete_can_retry_without_exhausting_source_generation() {
    let fixture = Fixture::new().await;
    let source = fixture.finished_source("changed-destruction").await;
    fixture.project(&source).await;
    sqlx::query("CREATE TRIGGER reject_changed_clear BEFORE UPDATE OF generation ON sessions WHEN OLD.session_key='changed-destruction' AND NEW.generation<>OLD.generation BEGIN SELECT RAISE(FAIL,'clear-product-unavailable'); END")
        .execute(talos_store::test_fixtures::pool(&fixture.journal)).await.unwrap();
    fixture
        .service
        .clear_session(&fixture.actor, &source.identity.session_id)
        .await
        .expect_err("failed execution clear must preserve the original generation");
    assert!(fixture
        .journal
        .checkpoint(&source.identity)
        .await
        .unwrap()
        .is_some());
    assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));
    sqlx::query("DROP TRIGGER reject_changed_clear")
        .execute(talos_store::test_fixtures::pool(&fixture.journal))
        .await
        .unwrap();

    sqlx::query("CREATE TRIGGER reject_changed_delete BEFORE UPDATE OF settings ON sessions WHEN OLD.session_key='changed-destruction' AND NEW.settings IS NULL BEGIN SELECT RAISE(FAIL,'delete-product-unavailable'); END")
        .execute(fixture.storage.pool()).await.unwrap();
    fixture
        .service
        .delete_session(&fixture.actor, &source.identity.session_id)
        .await
        .expect_err("retirement may commit before the product deletion fails");
    assert!(fixture
        .journal
        .is_retired(&source.identity.session_id)
        .await
        .unwrap());
    assert!(fixture
        .product
        .get_session_record(&source.identity.session_id)
        .await
        .unwrap()
        .is_some());
    assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));
    sqlx::query("DROP TRIGGER reject_changed_delete")
        .execute(fixture.storage.pool())
        .await
        .unwrap();

    // Retirement hides the Session from normal reads while retaining cleanup authority.
    assert!(fixture
        .service
        .sessions
        .load_record(&source.identity.session_id)
        .await
        .unwrap()
        .is_none());
    assert!(fixture
        .service
        .delete_session(&Actor::regular("other-user"), &source.identity.session_id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    assert!(fixture.service.delete_session(&fixture.actor, &source.identity.session_id)
        .await.expect("changing cleanup operations must not make the retained product permanently undeletable"));
    fixture.assert_source_removed(&source, true).await;
    assert!(fixture
        .product
        .get_session_record(&source.identity.session_id)
        .await
        .unwrap()
        .is_none());
    fixture
        .service
        .turns
        .reconcile_execution_events(&source.identity.session_id)
        .await
        .unwrap();
    assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));
}

#[tokio::test]
async fn reset_clears_the_complete_session_history_summary() {
    let f = Fixture::new().await;
    let id = "clear-summary";
    let source = f.finished_source(id).await;
    f.project(&source).await;
    let before = f.service.get_session(&f.actor, id).await.unwrap();
    assert!(before.message_count > 0);
    assert_eq!(before.usage.tokens.total_tokens, 5);
    let refreshed = f.service.rebuild_session_view(&f.actor, id).await.unwrap();
    assert_eq!(refreshed.usage, before.usage);
    assert_eq!(refreshed.message_count, before.message_count);
    let cleared = f.service.clear_session(&f.actor, id).await.unwrap();
    let record = f.service.sessions.load_record(id).await.unwrap().unwrap();
    assert_eq!(record.last_activity, cleared.last_activity);
    assert_eq!(record.title, talos_types::DEFAULT_SESSION_TITLE);
    assert_eq!(record.message_count, 0);
    assert_eq!(record.latest_turn_seq, 0);
    assert_eq!(record.usage, talos_types::SessionUsage::default());
    assert_eq!(f.usage(id).await, (1, 5));
}
