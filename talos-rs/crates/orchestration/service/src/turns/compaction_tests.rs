use crate::test_support::service_fixture::*;
use agent_protocol::AgentRunParams;
use talos_error::SessionOwnerKind;
use talos_run_control::SessionOwner;

#[tokio::test]
async fn dropped_compaction_request_holds_session_until_background_work_settles() {
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (service, _, journal) = test_application_with_execution(
        TestAgentExecution::fixture(TestAgentExecutionMode::AdmissionBlocked {
            reached: reached.clone(),
            release: release.clone(),
        }),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    let session_id = "dropped-compaction";
    service
        .create_http_session(&actor, session_id)
        .await
        .unwrap();
    service
        .create_http_session(&actor, "another-session")
        .await
        .unwrap();
    let locks = tempfile::tempdir().unwrap();
    service.set_session_owner(SessionOwner::new(locks.path(), SessionOwnerKind::Server));
    let peer = SessionOwner::new(locks.path(), SessionOwnerKind::Tui);

    // Selecting the notification drops the request future, not its background task.
    tokio::select! {
        result = service.compact_session(&actor, session_id) => panic!("compaction returned before release: {result:?}"),
        reached = tokio::time::timeout(Duration::from_secs(5), reached.notified()) => {
            reached.expect("background compaction must reach the coordinator");
        }
    }
    let gate = service
        .execution_gate
        .for_key(talos_types::LOCAL_COMPUTER_ID);
    drop(gate.try_write().expect("compact must not pin the node"));
    tokio::time::timeout(
        Duration::from_secs(2),
        service.get_session(&actor, "another-session"),
    )
    .await
    .expect("an unrelated session must remain readable")
    .unwrap();
    assert!(peer
        .pin(session_id)
        .err()
        .unwrap()
        .is_code(talos_error::ErrorCode::SessionHeld));

    release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), service.drain_execution_delivery())
        .await
        .expect("background compaction must settle");
    peer.pin(session_id).expect("drain releases the lease");
    let terminal = journal
        .terminal_events(session_id, None, 1)
        .await
        .unwrap()
        .pop()
        .expect("compaction must have committed a terminal event");
    assert!(matches!(
        terminal.1.payload,
        CanonicalAgentEventPayload::TurnCompleted(_)
    ));
}

#[tokio::test]
async fn explicit_compaction_returns_original_failure_after_durable_settlement() {
    let original = TalosError::from_source(
        talos_error::ErrorCode::ProviderUnavailable,
        "Compaction provider disconnected",
        std::io::Error::other("original transport failure"),
    );
    let (service, _store) = test_application(
        TestAgentExecution::fixture(TestAgentExecutionMode::Compaction {
            usage: TokenUsage::default(),
            error: Some(original.clone()),
        }),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "compact-failed")
        .await
        .expect("create session");
    let error = service
        .compact_session(&actor, "compact-failed")
        .await
        .expect_err("return failure");
    assert!(service
        .events
        .event_service()
        .pending_settlements("compact-failed")
        .await
        .unwrap()
        .is_empty());
    assert_eq!(error.error_code(), original.error_code());
    assert!(std::ptr::eq(error.backtrace(), original.backtrace()));
    assert!(std::error::Error::source(&error)
        .unwrap()
        .is::<std::io::Error>());
    let recovery = service
        .recover_timeline(
            &actor,
            talos_types::RecoverTimelineRequest {
                session_id: "compact-failed".into(),
                after_event_id: None,
                replay_limit: Some(16),
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        recovery
            .replay
            .events
            .last()
            .unwrap()
            .event
            .agent_event()
            .unwrap()
            .payload,
        CanonicalAgentEventPayload::TurnFailed(_)
    ));
    assert_eq!(recovery.active_turn, None);
}

#[tokio::test]
async fn explicit_compaction_records_execution_usage_and_accounting() {
    let compaction_usage = TokenUsage {
        input_tokens: 3,
        output_tokens: 2,
        total_tokens: 5,
        ..TokenUsage::default()
    };
    let (service, store) = test_application_mode(TestAgentExecutionMode::Compaction {
        usage: compaction_usage.clone(),
        error: None,
    })
    .await;
    let actor = Actor::regular("member-user");
    let session_id = "session-compact-usage";

    service
        .create_http_session(&actor, session_id)
        .await
        .unwrap();

    let before = store.get_session_record(session_id).await.unwrap().unwrap();
    let compacted = service.compact_session(&actor, session_id).await.unwrap();
    let reloaded = service.get_session(&actor, session_id).await.unwrap();
    let stored = store.get_session_record(session_id).await.unwrap().unwrap();
    assert_eq!(compacted.usage.tokens, compaction_usage);
    assert_eq!(reloaded.usage, compacted.usage);
    assert_eq!(stored, before);
    let profile = service.read_profile(&actor).await.unwrap();
    assert!(profile.usage_available);
    assert_eq!(
        profile.usage,
        TokenUsage {
            cache_creation_input_tokens: Some(0),
            cache_read_input_tokens: Some(0),
            ..compaction_usage
        }
    );
    assert_eq!(profile.usage_session_count, 0);
    assert_eq!(profile.model_usage[0].turn_count, 0);
}

#[tokio::test]
async fn compaction_preserves_measured_context_and_accumulates_existing_usage() {
    for initial in [
        TokenUsage {
            input_tokens: 10,
            output_tokens: 4,
            total_tokens: 14,
            ..Default::default()
        },
        TokenUsage::default(),
    ] {
        let compaction_usage = TokenUsage {
            input_tokens: 3,
            output_tokens: 2,
            total_tokens: 5,
            ..Default::default()
        };
        let (service, _, journal) = test_application_with_execution(
            TestAgentExecution::fixture(TestAgentExecutionMode::Compaction {
                usage: compaction_usage.clone(),
                error: None,
            }),
            configured_test_config(),
        )
        .await;
        let actor = Actor::regular("member-user");
        let session_id = "compaction-context";
        service
            .create_http_session(&actor, session_id)
            .await
            .unwrap();
        let record = service
            .sessions
            .load_record(session_id)
            .await
            .unwrap()
            .unwrap();
        let identity = AgentTurnRef::new(session_id, "initial-turn");
        let context = service
            .sessions
            .build_agent_context(&record, identity.clone())
            .await
            .unwrap();
        let scope = context.session.clone();
        let input = crate::turns::completed_agent_user_input(
            &identity.turn_id,
            "initial-input",
            crate::test_support::test_user_input("initial work"),
            1,
        )
        .unwrap();
        let admission =
            crate::test_support::canonical_user_admission(identity.clone(), input.clone(), 1, true);
        let mut reducer = agent_protocol::AgentEventReducer::new(identity.clone());
        for event in &admission {
            reducer.apply(event.clone()).unwrap();
        }
        journal
            .admit(
                &scope,
                &agent_protocol::AgentExecutionCommand::Run {
                    params: Box::new(AgentRunParams {
                        child_start: None,
                        context,
                        input,
                        agent_origin: None,
                        session_input: None,
                        subagent_limit: None,
                        command: None,
                        automation_origin: None,
                        intent: agent_protocol::AgentRunIntent::Start,
                    }),
                },
                admission,
                &reducer.checkpoint(),
            )
            .await
            .unwrap();
        let measured = talos_types::ContextUsage::new(20, 100, 80, 1).unwrap();
        let metrics = AgentRunMetrics {
            usage: initial.clone(),
            context: Some(measured.clone()),
            ..Default::default()
        };
        let mut terminal = Vec::new();
        for payload in [
            CanonicalAgentEventPayload::MetricsUpdated(metrics.clone()),
            CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
                stop_reason: talos_agent_api::AgentStopReason::EndTurn,
            }),
        ] {
            let event = CanonicalAgentEvent {
                identity: identity.clone(),
                sequence: reducer.next_sequence(),
                occurred_at: 2,
                payload,
            };
            reducer.apply(event.clone()).unwrap();
            terminal.push(event);
        }
        journal
            .append(
                &scope,
                terminal,
                &reducer.checkpoint(),
                Some(agent_protocol::AgentExecutionSettlement::Finished {
                    missing_registration: None,
                    memory_usage: vec![],
                    metrics,
                }),
            )
            .await
            .unwrap();
        service
            .turns
            .reconcile_execution_events(session_id)
            .await
            .unwrap();
        let before = service.get_session(&actor, session_id).await.unwrap();
        assert_eq!(before.usage.tokens, initial.clone());
        assert_eq!(before.usage.context, Some(measured.clone()));
        let compacted = service.compact_session(&actor, session_id).await.unwrap();
        let reloaded = service.get_session(&actor, session_id).await.unwrap();
        let mut expected = initial;
        expected.accumulate(&compaction_usage);
        assert_eq!(compacted.usage.tokens, expected);
        assert_eq!(compacted.usage.context, Some(measured));
        assert_eq!(reloaded.usage, compacted.usage);
    }
}

#[tokio::test]
async fn explicit_compaction_persists_one_canonical_lifecycle() {
    let (service, _store) = test_application_mode(TestAgentExecutionMode::ExecutionFailed).await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-compact-events")
        .await
        .expect("session should be created");

    let session = service
        .compact_session(&actor, "session-compact-events")
        .await
        .expect("compaction should complete");
    assert_eq!(session.message_count, 0);

    let recovery = service
        .recover_timeline(
            &actor,
            talos_types::RecoverTimelineRequest {
                session_id: "session-compact-events".into(),
                after_event_id: None,
                replay_limit: Some(16),
            },
        )
        .await
        .expect("compaction timeline should be recoverable");
    let events = recovery.replay.events;
    assert_eq!(events.len(), 8);
    assert!(matches!(
        events[0].event.agent_event().unwrap().payload,
        CanonicalAgentEventPayload::TurnStarted(_)
    ));
    assert!(matches!(
        events[1].event.agent_event().unwrap().payload,
        CanonicalAgentEventPayload::MessageStarted(_)
    ));
    assert!(matches!(
        events[2].event.agent_event().unwrap().payload,
        CanonicalAgentEventPayload::MessageBlockStarted(_)
    ));
    assert!(matches!(
        events[3].event.agent_event().unwrap().payload,
        CanonicalAgentEventPayload::MessageBlockDelta(_)
    ));
    assert!(matches!(
        events[4].event.agent_event().unwrap().payload,
        CanonicalAgentEventPayload::MessageBlockCompleted(_)
    ));
    assert!(matches!(
        events[5].event.agent_event().unwrap().payload,
        CanonicalAgentEventPayload::MessageCompleted(_)
    ));
    assert!(matches!(
        events[6].event.agent_event().unwrap().payload,
        CanonicalAgentEventPayload::MetricsUpdated(_)
    ));
    assert!(matches!(
        events[7].event.agent_event().unwrap().payload,
        CanonicalAgentEventPayload::TurnCompleted(_)
    ));
    let identity = &events[0].event.agent_event().unwrap().identity;
    assert_eq!(identity.session_id, "session-compact-events");
    assert!(events
        .iter()
        .all(|event| event.event.agent_event().unwrap().identity == *identity));
    assert_eq!(recovery.active_turn, None);
}
