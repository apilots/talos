use crate::test_support::service_fixture::*;
use crate::{Actor, TalosService};

async fn deletion_fixture(mode: TestAgentExecutionMode) -> (TalosService, Arc<SqliteSessionStore>) {
    let (service, store) = test_application_mode(mode).await;
    service
        .create_http_session(&Actor::regular("member-user"), "delete-target")
        .await
        .unwrap();
    (service, store)
}

#[tokio::test]
async fn unresponsive_execution_verification_or_cleanup_cannot_hang_or_delete_the_session() {
    for mode in [
        TestAgentExecutionMode::ExecutionStateBlocked,
        TestAgentExecutionMode::ExecutionClearBlocked,
    ] {
        let (service, store) = deletion_fixture(mode).await;
        let actor = Actor::regular("member-user");
        service
            .message_queue
            .add(
                "delete-target",
                crate::test_support::test_user_input("retained"),
            )
            .unwrap();
        let error = tokio::time::timeout(
            Duration::from_secs(3),
            service.delete_session(&actor, "delete-target"),
        )
        .await
        .expect("deletion must return within its bounded preflight")
        .unwrap_err();
        assert_eq!(
            error.error_code(),
            talos_error::ErrorCode::ServiceUnavailable
        );
        assert!(store
            .get_session_record("delete-target")
            .await
            .unwrap()
            .is_some());
        assert_eq!(
            service
                .message_queue
                .list("delete-target")
                .unwrap()
                .messages
                .len(),
            1
        );
        // The timed-out operation must release the Computer admission lock.
        assert!(tokio::time::timeout(
            Duration::from_secs(1),
            service
                .execution_gate
                .for_key(talos_types::LOCAL_COMPUTER_ID)
                .write_owned()
        )
        .await
        .is_ok());
    }
}

#[tokio::test]
async fn execution_reported_active_turn_rejects_clear_and_deletion_with_records_preserved() {
    let (service, store) = deletion_fixture(TestAgentExecutionMode::ExecutionStateActive).await;
    let error = service
        .clear_session(&Actor::regular("member-user"), "delete-target")
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::ActiveTurnRunning));
    let error = service
        .delete_session(&Actor::regular("member-user"), "delete-target")
        .await
        .unwrap_err();
    assert_eq!(
        error.error_code(),
        talos_error::ErrorCode::ActiveTurnRunning
    );
    assert!(store
        .get_session_record("delete-target")
        .await
        .unwrap()
        .is_some());
}

#[tokio::test]
async fn stale_parent_or_child_activity_cannot_substitute_for_execution_verification() {
    for active_child in [false, true] {
        let (service, store, journal) = test_application_with_execution(
            TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionStateUnavailable),
            configured_test_config(),
        )
        .await;
        service
            .create_http_session(&Actor::regular("member-user"), "delete-target")
            .await
            .unwrap();
        let active_session = if active_child {
            let mut child = service
                .sessions
                .load_record("delete-target")
                .await
                .unwrap()
                .unwrap();
            child.id = "idle-child".into();
            child.tree_root_session_id = Some("delete-target".into());
            store.insert_session_record(&child).await.unwrap();
            child.id = "active-child".into();
            store.insert_session_record(&child).await.unwrap();
            child.id
        } else {
            "delete-target".into()
        };
        let identity = AgentTurnRef::new(&active_session, "running-turn");
        let message = crate::turns::completed_agent_user_input(
            &identity.turn_id,
            "running-input",
            crate::test_support::test_user_input("running"),
            1,
        )
        .unwrap();
        let events =
            crate::test_support::canonical_user_admission(identity.clone(), message, 1, true);
        let record = store
            .get_session_record(&active_session)
            .await
            .unwrap()
            .unwrap();
        let config = configured_test_config();
        let session = AgentSessionContext::from_saved_ids(
            record.session_kind,
            record.provider_kind,
            record.bound_agent_id.clone(),
            record.id.clone(),
            record.workspace_id.clone(),
            record.user_id.clone(),
        );
        let context = AgentContext {
            tree_identity: if let Some(root) = record.tree_root_session_id {
                talos_types::SessionTreeIdentity::Subagent {
                    side: None,
                    tree_root_session_id: root,
                    parent: AgentTurnRef::new("delete-target", "parent-turn"),
                    path: "/root/child".parse().unwrap(),
                }
            } else {
                talos_types::SessionTreeIdentity::Primary
            },
            history_cursor: None,
            session,
            turn_id: identity.turn_id,
            project_id: None,
            working_directory: None,
            environment: None,
            model: None,
            model_selection: talos_types::ModelSelection::without_reasoning(
                talos_types::ModelRef {
                    provider: config.llm.provider,
                    id: config.llm.model,
                },
            ),
            permission_mode: None,
        };
        if active_child {
            let root_record = store
                .get_session_record("delete-target")
                .await
                .unwrap()
                .unwrap();
            let root_id = AgentTurnRef::new("delete-target", "parent-turn");
            let mut root_context = context.clone();
            root_context.tree_identity = talos_types::SessionTreeIdentity::Primary;
            root_context.turn_id = root_id.turn_id.clone();
            root_context.session = AgentSessionContext::from_saved_ids(
                root_record.session_kind,
                root_record.provider_kind,
                root_record.bound_agent_id,
                root_record.id,
                root_record.workspace_id,
                root_record.user_id,
            );
            let input = crate::turns::completed_agent_user_input(
                &root_id.turn_id,
                "root-input",
                crate::test_support::test_user_input("root"),
                1,
            )
            .unwrap();
            let mut root_events =
                crate::test_support::canonical_user_admission(root_id.clone(), input, 1, true);
            root_events.push(CanonicalAgentEvent {
                identity: root_id,
                sequence: root_events.last().unwrap().sequence + 1,
                occurred_at: 2,
                payload: CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
                    stop_reason: talos_agent_api::AgentStopReason::EndTurn,
                }),
            });
            crate::test_support::runtime::seed_journal(
                journal.as_ref(),
                async { root_context },
                root_events,
                None,
                None,
            )
            .await;
        }
        crate::test_support::runtime::seed_journal(
            journal.as_ref(),
            async { context },
            events,
            None,
            None,
        )
        .await;
        let error = service
            .delete_session(&Actor::regular("member-user"), "delete-target")
            .await
            .unwrap_err();
        assert!(error.is_code(talos_error::ErrorCode::ServiceUnavailable));
        assert!(store
            .get_session_record("delete-target")
            .await
            .unwrap()
            .is_some());
        assert!(journal
            .active_turn_state(&active_session)
            .await
            .unwrap()
            .is_some());
    }
}

#[tokio::test]
async fn offline_verification_reports_the_deletion_protection_and_retains_its_typed_cause() {
    let (service, store) =
        deletion_fixture(TestAgentExecutionMode::ExecutionStateUnavailable).await;
    let error = service
        .delete_session(&Actor::regular("member-user"), "delete-target")
        .await
        .unwrap_err();
    assert_eq!(
        error.error_code(),
        talos_error::ErrorCode::ServiceUnavailable
    );
    assert_eq!(
        error.to_api_error().message,
        "Session deletion could not confirm idle execution. Retry when its Computer is available."
    );
    let cause = std::error::Error::source(&error)
        .unwrap()
        .downcast_ref::<TalosError>()
        .unwrap();
    assert_eq!(
        cause.error_code(),
        talos_error::ErrorCode::ServiceUnavailable
    );
    assert!(store
        .get_session_record("delete-target")
        .await
        .unwrap()
        .is_some());
}

#[tokio::test]
async fn side_title_and_deletion_are_owner_scoped() {
    use talos_types::{SessionPatch, SessionSendInput, SessionSendRequest, SessionSideChatRequest};
    let (service, _) = test_application(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        configured_test_config_with_turn_model(),
    )
    .await;
    let owner = Actor::regular("alice");
    let stranger = Actor::regular("bob");
    service
        .create_http_session(&owner, "side-root")
        .await
        .unwrap();
    let parent = service
        .send_session_message(
            &owner,
            SessionSendRequest {
                session_id: "side-root".into(),
                client_request_id: "parent".into(),
                input: SessionSendInput::Text {
                    text: "Main question".into(),
                },
            },
        )
        .await
        .unwrap()
        .turn;
    let side = service
        .session_side_chat(
            &owner,
            SessionSideChatRequest {
                session_id: "side-root".into(),
                side_id: None,
                client_request_id: "side".into(),
                model_selection: None,
                user_permission_mode: None,
                input: crate::test_support::test_user_input("Side question"),
            },
        )
        .await
        .unwrap();
    let rename = || SessionPatch {
        title: Some("Renamed side".into()),
        ..Default::default()
    };
    assert!(service
        .patch_session(&stranger, &side.session_id, rename())
        .await
        .is_err());
    assert!(service
        .patch_session(
            &owner,
            &side.session_id,
            SessionPatch {
                pinned: Some(true),
                ..Default::default()
            }
        )
        .await
        .is_err());
    assert_eq!(
        service
            .patch_session(&owner, &side.session_id, rename())
            .await
            .unwrap()
            .title,
        "Renamed side"
    );
    assert!(service
        .delete_session(&stranger, &side.session_id)
        .await
        .is_err());
    assert!(service
        .delete_session(&owner, &side.session_id)
        .await
        .is_err());
    service
        .interrupt_turn(
            &owner,
            talos_agent_api::InterruptTurnRequest {
                identity: side.clone(),
            },
        )
        .await
        .unwrap();
    assert!(service
        .delete_session(&owner, &side.session_id)
        .await
        .unwrap());
    assert!(service
        .get_active_turn(&owner, "side-root")
        .await
        .unwrap()
        .active_turn
        .is_some());
    service
        .interrupt_turn(
            &owner,
            talos_agent_api::InterruptTurnRequest { identity: parent },
        )
        .await
        .unwrap();
}
