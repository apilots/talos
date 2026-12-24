use super::*;
use talos_agent_api::AgentTurnRef;

pub(super) struct TestAutomationSkills;
impl crate::agent::automation::AutomationSkillResolver for TestAutomationSkills {
    fn resolve<'a>(
        &'a self,
        _: &'a agent_protocol::AgentContext,
        mode: talos_types::AutomationMode,
    ) -> futures_util::future::BoxFuture<'a, TalosResult<talos_types::SkillSelector>> {
        Box::pin(async move {
            Ok(talos_types::SkillSelector::selection(
                mode.skill_name(),
                format!("/verified-system/{}/SKILL.md", mode.skill_name()),
            ))
        })
    }
}

async fn queue_history(
    service: &TurnService,
    timeline: Arc<crate::TimelineEventService>,
) -> crate::SessionHistoryService {
    let session = service
        .execution
        .sessions
        .load_record("s1")
        .await
        .unwrap()
        .unwrap();
    let scope = service
        .execution
        .sessions
        .build_agent_session_context(&session)
        .await
        .unwrap();
    let events = crate::TimelineSubscriptionService::new(timeline)
        .for_session(&service.execution.coordinator, scope);
    crate::SessionHistoryService::new(events.event_service().clone())
}

fn log_dispatch(path: &std::path::Path) -> tracing::Dispatch {
    tracing::Dispatch::new(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(Mutex::new(std::fs::File::create(path).unwrap()))
            .finish(),
    )
}

#[tokio::test]
async fn profile_write_failure_is_reported_once_without_stopping_queued_turns() {
    let logs = tempfile::tempdir().unwrap();
    let log_path = logs.path().join("profile.log");
    let dispatch = log_dispatch(&log_path);
    let _subscriber = tracing::dispatcher::set_default(&dispatch);
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, timeline, store, queue) = test_service_with_storage(
        execution.clone(),
        Arc::new(RecordingAgentCoordinator),
        storage.clone(),
    )
    .await;
    create_test_session_record(&service, store).await;
    sqlx::query("CREATE TRIGGER reject_profile BEFORE INSERT ON turn_usage WHEN NEW.turn_id = (SELECT turn_id FROM turn_admissions ORDER BY first_offset LIMIT 1) BEGIN SELECT RAISE(FAIL, 'profile-write-sentinel'); END")
        .execute(talos_store::test_fixtures::pool(&execution_journal(&execution))).await.unwrap();
    queue.add("s1", test_user_input("first")).unwrap();
    queue.add("s1", test_user_input("next")).unwrap();
    let mut first_client = timeline.subscribe_live_events();
    let mut second_client = timeline.subscribe_live_events();
    let first = start_next_queued(&service).await.unwrap();
    wait_for_stream_requests(execution.as_ref(), 2).await;
    // Execution admission of the successor no longer waits for product projection.
    let replay = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let replay = timeline.list_events_after("s1", None, 100).await.unwrap();
            if replay.iter().any(|event| {
                matches!(
                    event.event,
                    talos_agent_api::TimelineEventPayload::SystemNotice(_)
                )
            }) {
                return replay;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the failed first usage write must publish its notice");
    let notice = replay
        .iter()
        .find(|event| {
            matches!(
                event.event,
                talos_agent_api::TimelineEventPayload::SystemNotice(_)
            )
        })
        .unwrap();
    for client in [&mut first_client, &mut second_client] {
        let mut delivered = None;
        while let Ok(event) = client.try_recv() {
            if event.event_id == notice.event_id {
                delivered = Some(event);
            }
        }
        assert_eq!(delivered.as_ref(), Some(notice));
    }
    let history = queue_history(&service, timeline.clone())
        .await
        .read("s1", None, None)
        .await
        .unwrap();
    let turn = history
        .data
        .iter()
        .find(|turn| turn.identity.turn_id == first.turn_id)
        .unwrap();
    assert!(matches!(
        turn.result,
        talos_agent_api::AgentRunResult::Completed(_)
    ));
    assert_eq!(turn.notices, vec![notice.clone()]);
    let talos_agent_api::TimelineEventPayload::SystemNotice(data) = &notice.event else {
        unreachable!()
    };
    assert!(
        matches!(&data.notice.content, talos_agent_api::SystemNoticeContent::Error(error) if error.code == talos_error::ErrorCode::InternalError)
    );
    let content = std::fs::read_to_string(log_path).unwrap();
    assert_eq!(
        content.matches("application failure").count(),
        1,
        "{content}"
    );
    assert!(
        content.contains("profile-write-sentinel") && content.contains("backtrace_status=Captured"),
        "{content}"
    );
}

async fn fail_turn_with_usage(
    execution: &RecordingAgentExecution,
    _storage: &SqliteStorage,
    identity: &AgentTurnRef,
) {
    execution_journal(execution)
        .profile_store()
        .record_turn_usage(talos_store::profile::TurnUsageUpdate {
            user_id: "u1".into(),
            session_id: identity.session_id.clone(),
            turn_id: identity.turn_id.clone(),
            request_id: "profile-original".into(),
            model_ref: ModelRef {
                provider: "mock".into(),
                id: "model-1".into(),
            },
            usage: Default::default(),
            usage_available: false,
            stop_reason: StopReason::WaitingUserAction,
            timezone: "UTC".into(),
            completed_at_ms: 1000,
            usage_date: "2026-09-06".into(),
        })
        .await
        .unwrap();
    fail_execution_fixture(execution, talos_error::ErrorCode::InternalError).await;
}

#[tokio::test]
async fn profile_discard_failure_preserves_the_error_and_dispatches_queued_work() {
    let logs = tempfile::tempdir().unwrap();
    let log_path = logs.path().join("profile-discard.log");
    let dispatch = log_dispatch(&log_path);
    let _subscriber = tracing::dispatcher::set_default(&dispatch);
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, timeline, store, queue) = test_service_with_storage(
        execution.clone(),
        Arc::new(RecordingAgentCoordinator),
        storage.clone(),
    )
    .await;
    create_test_session_record(&service, store.clone()).await;
    let identity = AgentTurnRef::new("s1", "failed-turn");
    let input = completed_agent_user_input("failed-turn", "message-1", test_user_input("first"), 1)
        .unwrap();
    seed_execution_fixture(
        &service,
        &store,
        &execution,
        canonical_user_admission(identity.clone(), input, 1, true),
    )
    .await;
    sqlx::query("CREATE TRIGGER reject_profile_discard BEFORE DELETE ON turn_usage BEGIN SELECT RAISE(FAIL, 'profile-discard-sentinel'); END")
        .execute(talos_store::test_fixtures::pool(&execution_journal(&execution))).await.unwrap();
    fail_turn_with_usage(&execution, &storage, &identity).await;
    let journal = execution.execution_store.lock().unwrap().clone().unwrap();
    let scope = journal.session_scope("s1").await.unwrap().unwrap();
    let original_settlement = journal.settlement(&identity).await.unwrap().unwrap();
    let original_cursor = journal
        .read_events(agent_protocol::AgentSessionEventsParams {
            session: scope,
            after_cursor: None,
            limit: 256,
        })
        .await
        .unwrap()
        .next_cursor;
    *execution.hold_running_turn.lock().unwrap() = true;
    service.reconcile_execution_events("s1").await.unwrap();
    // The fixture seeded a terminal receipt without an in-process invocation.
    // Recovery projects that fact. A new enqueue runs at the execution runtime itself.
    assert!(execution.stream_requests.lock().unwrap().is_empty());
    service
        .queue_command(
            &test_session(),
            agent_protocol::QueueCommand::Add(test_user_input("next")),
        )
        .await
        .unwrap();
    assert!(queue.list("s1").unwrap().messages.is_empty());
    wait_for_stream_requests(execution.as_ref(), 1).await;
    let usage_journal = execution_journal(&execution);
    let usage_count = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM turn_usage WHERE session_id='s1' AND turn_id='failed-turn'",
        )
        .fetch_one(talos_store::test_fixtures::pool(&usage_journal))
        .await
        .unwrap()
    };
    assert_eq!(usage_count().await, 1);
    let receipt = service
        .execution
        .event_service
        .pending_settlements("s1")
        .await
        .unwrap()
        .into_iter()
        .find(|receipt| receipt.identity == identity)
        .expect("failed product effect must retain its receipt");
    assert_eq!(receipt.cursor, original_cursor);
    // The same failed write stays retryable without republishing its warning.
    service.recover_pending_settlements("s1").await.unwrap();
    let notices = timeline
        .turn_notices(std::slice::from_ref(&identity), i64::MAX)
        .await
        .unwrap();
    let [notice] = notices.as_slice() else {
        panic!("one controlled discard failure must publish one notice");
    };
    assert!(
        matches!(&notice.event, talos_agent_api::TimelineEventPayload::SystemNotice(data)
        if data.notice.level == talos_types::TalosTimelineNoticeLevel::Warning
        && matches!(&data.notice.content, talos_agent_api::SystemNoticeContent::Error(error) if error.code == talos_error::ErrorCode::InternalError))
    );
    let safe = serde_json::to_string(notice).unwrap();
    for private in [
        "profile-discard-sentinel",
        "DELETE",
        "turn_usage",
        "backtrace_status",
    ] {
        assert!(
            !safe.contains(private),
            "notice leaked private diagnostics: {safe}"
        );
    }
    let content = std::fs::read_to_string(&log_path).unwrap();
    assert!(
        content.contains("profile-discard-sentinel")
            && content.contains("discard_turn_usage")
            && content.contains("backtrace_status=Captured"),
        "{content}"
    );
    let reports = content
        .lines()
        .filter(|line| {
            line.contains("application failure") && line.contains("profile-discard-sentinel")
        })
        .count();
    assert_eq!(reports, 1, "{content}");
    let next = execution.stream_requests.lock().unwrap()[0].clone();
    assert_ne!(next.context.identity(), identity);
    assert!(matches!(&next.input.blocks[0].content,
        talos_agent_api::AgentMessageBlockContent::UserContent(talos_agent_api::AgentUserContent::Text { text }) if text == "next"));

    sqlx::query("DROP TRIGGER reject_profile_discard")
        .execute(talos_store::test_fixtures::pool(&execution_journal(
            &execution,
        )))
        .await
        .unwrap();
    service.recover_pending_settlements("s1").await.unwrap();
    assert_eq!(usage_count().await, 0);
    assert!(service
        .execution
        .event_service
        .pending_settlements("s1")
        .await
        .unwrap()
        .iter()
        .all(|receipt| receipt.cursor != original_cursor));
    assert_eq!(execution.stream_requests.lock().unwrap().len(), 1);
    service.recover_pending_settlements("s1").await.unwrap();
    assert_eq!(execution.stream_requests.lock().unwrap().len(), 1);
    assert_eq!(
        timeline
            .turn_notices(std::slice::from_ref(&identity), i64::MAX)
            .await
            .unwrap(),
        notices
    );
    assert_eq!(
        journal.settlement(&identity).await.unwrap().unwrap(),
        original_settlement
    );
    let retried_log = std::fs::read_to_string(&log_path).unwrap();
    assert_eq!(
        retried_log
            .lines()
            .filter(|line| line.contains("application failure")
                && line.contains("profile-discard-sentinel"))
            .count(),
        reports
    );

    complete_held_turn(&service, execution.as_ref()).await;
}

#[tokio::test]
async fn committed_failure_recovery_releases_execution_and_dispatches_the_queue() {
    {
        let logs = tempfile::tempdir().unwrap();
        let log_path = logs.path().join("recovery.log");
        let dispatch = log_dispatch(&log_path);
        let subscriber = tracing::dispatcher::set_default(&dispatch);
        let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
        let execution = Arc::new(RecordingAgentExecution::default());
        let coordinator = Arc::new(RecordingAgentCoordinator);
        let (service, _, store, queue) =
            test_service_with_storage(execution.clone(), coordinator, storage.clone()).await;
        create_test_session_record(&service, store.clone()).await;
        *execution.provider_error.lock().unwrap() = Some(TalosError::new(
            talos_error::ErrorCode::InternalError,
            "injected Provider failure",
        ));
        queue.add("s1", test_user_input("first")).unwrap();
        queue.add("s1", test_user_input("next")).unwrap();
        let first = start_next_queued(&service).await.unwrap();
        wait_for_stream_requests(execution.as_ref(), 2).await;
        let journal = execution.execution_store.lock().unwrap().clone().unwrap();
        let events = journal
            .turn_events(&AgentTurnRef::new("s1", first.turn_id))
            .await
            .unwrap();
        let terminal = events
            .iter()
            .filter(|event| event.payload.is_terminal())
            .collect::<Vec<_>>();
        assert!(
            matches!(terminal.as_slice(), [event] if matches!(&event.payload,
                CanonicalAgentEventPayload::TurnFailed(failure) if failure.error.code == talos_error::ErrorCode::InternalError
            ))
        );
        assert!(events
            .windows(2)
            .all(|pair| pair[1].sequence == pair[0].sequence + 1));
        assert_eq!(execution.stream_requests.lock().unwrap().len(), 2);
        drop(subscriber);
        drop(dispatch);
        let content = std::fs::read_to_string(log_path).unwrap();
        assert!(
            content.contains("injected"),
            "original diagnostics must reach the log"
        );
        assert_eq!(
            content.matches("application failure").count(),
            1,
            "{content}"
        );
    }
}

async fn wait_for_empty_queue(message_queue: &SessionMessageQueueService) {
    for _ in 0..20 {
        if message_queue.list("s1").unwrap().messages.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(message_queue.list("s1").unwrap().messages.is_empty());
}

#[tokio::test]
async fn queued_messages_auto_dispatch_in_fifo_order_after_fast_completion() {
    let agent_execution = Arc::new(RecordingAgentExecution::default());
    let (service, _event_service, store, message_queue) =
        test_service(agent_execution.clone()).await;
    create_test_session_record(&service, store.clone()).await;
    message_queue.add("s1", test_user_input("first")).unwrap();
    message_queue.add("s1", test_user_input("second")).unwrap();

    start_next_queued(&service)
        .await
        .expect("queue should contain a message");
    wait_for_stream_requests(agent_execution.as_ref(), 2).await;

    let second = agent_execution.stream_requests.lock().unwrap()[1]
        .context
        .identity();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !execution_journal(&agent_execution)
            .turn_events(&second)
            .await
            .unwrap()
            .iter()
            .any(|record| record.payload.is_terminal())
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the execution successor must settle without another request");
    let request_texts = agent_execution
        .stream_requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| match &request.input.blocks[0].content {
            talos_agent_api::AgentMessageBlockContent::UserContent(
                talos_agent_api::AgentUserContent::Text { text },
            ) => text.clone(),
            content => panic!("unexpected queued input: {content:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        request_texts,
        vec!["first".to_string(), "second".to_string()]
    );
    wait_for_empty_queue(&message_queue).await;
}

#[tokio::test]
async fn queued_messages_continue_after_a_failed_turn() {
    let logs = tempfile::tempdir().unwrap();
    let log_path = logs.path().join("turn.log");
    let dispatch = log_dispatch(&log_path);
    let subscriber = tracing::dispatcher::set_default(&dispatch);
    let agent_execution = Arc::new(RecordingAgentExecution {
        turn_errors_remaining: Mutex::new(1),
        ..Default::default()
    });
    let (service, _event_service, store, message_queue) =
        test_service(agent_execution.clone()).await;
    create_test_session_record(&service, store).await;
    message_queue.add("s1", test_user_input("fails")).unwrap();
    message_queue
        .add("s1", test_user_input("continues"))
        .unwrap();

    start_next_queued(&service)
        .await
        .expect("failed queued turn should still be accepted");
    wait_for_stream_requests(agent_execution.as_ref(), 2).await;
    wait_for_empty_queue(&message_queue).await;
    drop(subscriber);
    drop(dispatch);
    let content = std::fs::read_to_string(log_path).unwrap();
    assert_eq!(
        content.matches("application failure").count(),
        1,
        "{content}"
    );
}

#[tokio::test]
async fn automation_settlement_warning_preserves_usage_cleanup_and_queued_work() {
    let logs = tempfile::tempdir().unwrap();
    let log_path = logs.path().join("automation.log");
    let dispatch = log_dispatch(&log_path);
    let _subscriber = tracing::dispatcher::set_default(&dispatch);
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _, store, queue) = test_service_with_storage(
        execution.clone(),
        Arc::new(RecordingAgentCoordinator),
        storage.clone(),
    )
    .await;
    service
        .install_automation(store.automation_store())
        .unwrap();
    create_test_session_record(&service, store.clone()).await;
    let identity = AgentTurnRef::new("s1", "recovered-turn");
    let mut original = test_user_input("Original work");
    original.content.push(AgentUserContent::SkillSelection {
        name: "goal".into(),
        path: "/verified-system/goal/SKILL.md".into(),
    });
    let input =
        completed_agent_user_input(&identity.turn_id, "input-original", original, 1).unwrap();
    let session = test_session();
    let context = service
        .execution
        .sessions
        .build_agent_context(&session, identity.clone())
        .await
        .unwrap();
    seed_execution_fixture(
        &service,
        &store,
        &execution,
        canonical_user_admission(identity.clone(), input, 1, true),
    )
    .await;
    // Register work on the running Turn. Execution settlement and product usage
    // cleanup must retry independently when the execution receipt write fails.
    let slot = execution.runtime.lock().unwrap().upgrade().unwrap();
    let harness = slot.get().unwrap();
    harness
        .store()
        .register_session(&session.user_id, &context, false, harness.coordinator_id())
        .await
        .unwrap();
    harness
        .model(talos_types::AutomationModelRequest {
            caller: talos_types::AgentCaller {
                session_id: session.id,
                turn_id: identity.turn_id.clone(),
                provider_kind: session.provider_kind,
                bound_agent_id: session.bound_agent_id,
            },
            call_id: "create".into(),
            action: talos_types::AutomationAction::Goal {
                action: talos_types::GoalAction::Create {
                    objective: "Original work".into(),
                    token_budget: None,
                },
            },
        })
        .await
        .unwrap();
    fail_turn_with_usage(&execution, &storage, &identity).await;
    let journal = execution.execution_store.lock().unwrap().clone().unwrap();
    let automation = talos_store::SqliteExecutionAutomationStore::new(journal.clone());
    talos_store::test_fixtures::reject_automation_receipts(&journal, true).await;
    harness
        .scan_all(chrono::Utc::now().timestamp())
        .await
        .unwrap();
    service.reconcile_execution_events("s1").await.unwrap();
    assert_eq!(
        automation
            .pending_settlements(Some("s1"))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(service
        .execution
        .event_service
        .pending_settlements("s1")
        .await
        .unwrap()
        .is_empty());
    talos_store::test_fixtures::reject_automation_receipts(&journal, false).await;
    harness
        .scan_all(chrono::Utc::now().timestamp())
        .await
        .unwrap();
    service.recover_pending_settlements("s1").await.unwrap();
    assert!(automation
        .pending_settlements(Some("s1"))
        .await
        .unwrap()
        .is_empty());
    // The fixture seeded a terminal receipt without an in-process invocation.
    // Recovery projects that fact. A new enqueue runs at the execution runtime itself.
    assert!(execution.stream_requests.lock().unwrap().is_empty());
    service
        .queue_command(
            &test_session(),
            agent_protocol::QueueCommand::Add(test_user_input("Next ordinary work")),
        )
        .await
        .unwrap();
    assert!(queue.list("s1").unwrap().messages.is_empty());
    wait_for_stream_requests(execution.as_ref(), 1).await;
    let remaining_usage: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM turn_usage WHERE session_id='s1' AND turn_id='recovered-turn'",
    )
    .fetch_one(talos_store::test_fixtures::pool(&execution_journal(
        &execution,
    )))
    .await
    .unwrap();
    assert_eq!(remaining_usage, 0);
    assert!(queue.list("s1").unwrap().messages.is_empty());
    assert!(std::fs::read_to_string(log_path)
        .unwrap()
        .contains("Access execution storage"));
}

#[tokio::test]
async fn explicit_automation_without_registration_keeps_completion_and_publishes_notice() {
    for mode in [
        talos_types::AutomationMode::Goal,
        talos_types::AutomationMode::Loop,
    ] {
        let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
        let execution = Arc::new(RecordingAgentExecution {
            extra_rich_input: vec![agent_protocol::AgentUserContentKind::SkillSelection],
            ..Default::default()
        });
        let (service, timeline, store, queue) = test_service_with_storage(
            execution.clone(),
            Arc::new(RecordingAgentCoordinator),
            storage,
        )
        .await;
        service
            .install_automation(store.automation_store())
            .unwrap();
        create_test_session_record(&service, store.clone()).await;
        let mut input = test_user_input("Register this task");
        input.content.push(AgentUserContent::SkillSelection {
            name: mode.skill_name().into(),
            path: format!("/verified-system/{}/SKILL.md", mode.skill_name()),
        });
        queue.add("s1", input).unwrap();
        queue
            .add("s1", test_user_input("Next ordinary work"))
            .unwrap();
        let first = start_next_queued(&service).await.unwrap();
        wait_for_stream_requests(execution.as_ref(), 2).await;
        service.reconcile_execution_events("s1").await.unwrap();
        let journal = execution.execution_store.lock().unwrap().clone().unwrap();
        let (_, settlement) = journal
            .settlement(&AgentTurnRef::new("s1", &first.turn_id))
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(settlement,agent_protocol::AgentExecutionSettlement::Finished{missing_registration:Some(actual),..} if actual==mode)
        );
        service.recover_pending_settlements("s1").await.unwrap();
        service.recover_pending_settlements("s1").await.unwrap();
        assert!(service
            .execution
            .event_service
            .pending_settlements("s1")
            .await
            .unwrap()
            .iter()
            .all(|fact| fact.identity.turn_id != first.turn_id));

        let history = queue_history(&service, timeline.clone())
            .await
            .read("s1", None, None)
            .await
            .unwrap();
        let turn = history
            .data
            .iter()
            .find(|turn| turn.identity.turn_id == first.turn_id)
            .unwrap();
        assert!(matches!(
            turn.result,
            talos_agent_api::AgentRunResult::Completed(_)
        ));
        assert_eq!(turn.notices.len(), 1);
        let notice = &turn.notices[0];
        let talos_agent_api::TimelineEventPayload::SystemNotice(data) = &notice.event else {
            unreachable!()
        };
        let talos_agent_api::SystemNoticeContent::Error(error) = &data.notice.content else {
            unreachable!()
        };
        assert_eq!(error.code, talos_error::ErrorCode::ToolExecutionFailed);
        assert_eq!(
            error.message,
            match mode {
                talos_types::AutomationMode::Goal => "No Goal was created in this Turn.",
                talos_types::AutomationMode::Loop => "No Loop was created in this Turn.",
            }
        );
        assert!(timeline
            .list_events_after("s1", None, 100)
            .await
            .unwrap()
            .contains(notice));
        let journal = execution.execution_store.lock().unwrap().clone().unwrap();
        let snapshot = talos_store::SqliteExecutionAutomationStore::new(journal)
            .snapshot("s1")
            .await
            .unwrap();
        assert!(snapshot.goal.is_none() && snapshot.loops.is_empty());
    }
}

#[tokio::test]
async fn failed_projection_and_settlement_retry_without_another_submission() {
    // Failed transactions close their connection; keep the durable database alive.
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("projection.sqlite");
    let storage = Arc::new(
        SqliteStorage::new(database.to_str().unwrap())
            .await
            .unwrap(),
    );
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _, store, queue) = test_service_with_storage(
        execution.clone(),
        Arc::new(RecordingAgentCoordinator),
        storage.clone(),
    )
    .await;
    create_test_session_record(&service, store.clone()).await;
    sqlx::query("CREATE TRIGGER reject_projection BEFORE UPDATE OF delivered_offset ON sessions BEGIN SELECT RAISE(FAIL,'projection-unavailable'); END").execute(talos_store::test_fixtures::pool(&execution_journal(&execution))).await.unwrap();
    *execution.hold_running_turn.lock().unwrap() = true;
    let request = StartTurnRequest {
        provider_kind: Some(talos_types::AgentProviderKind::Kernel),
        git_placement: None,
        node_id: None,
        session_id: "s1".into(),
        input: test_user_input("admit once"),
        model_selection: None,
        user_permission_mode: None,
        project_id: None,
        current_directory: None,
        client_request_id: Some("durable-original".into()),
    };
    let first = submit_test_start(
        &service,
        test_session(),
        request.clone(),
        Some("durable-original"),
    )
    .await
    .unwrap();
    wait_for_stream_requests(&execution, 1).await;
    let pending = service
        .queue_command(
            &test_session(),
            agent_protocol::QueueCommand::Add(test_user_input(
                "queued once while projection is offline",
            )),
        )
        .await
        .unwrap();
    assert_eq!(pending.queue.messages.len(), 1);
    assert_eq!(execution.stream_requests.lock().unwrap().len(), 1);
    // Accounting now commits in the execution store with the terminal, before delivery.
    sqlx::query("CREATE TRIGGER reject_usage BEFORE INSERT ON turn_usage BEGIN SELECT RAISE(FAIL,'usage-unavailable'); END")
        .execute(talos_store::test_fixtures::pool(&execution_journal(&execution))).await.unwrap();
    *execution.hold_running_turn.lock().unwrap() = false;
    execution.finish_turn.notify_one();
    let journal = execution.execution_store.lock().unwrap().clone().unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if journal
                .settlement(&AgentTurnRef::new("s1", &first.turn_id))
                .await
                .unwrap()
                .is_some()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let pending_usage: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM execution_events WHERE usage_pending=1)")
            .fetch_one(talos_store::test_fixtures::pool(&journal))
            .await
            .unwrap();
    assert!(
        pending_usage,
        "failed execution accounting must remain recoverable"
    );
    // Autonomous work is independent of the failed projection.
    wait_for_stream_requests(&execution, 2).await;
    assert_eq!(execution.stream_requests.lock().unwrap().len(), 2);
    // The provider can run before the execution store acknowledges the reservation.
    tokio::time::timeout(Duration::from_secs(2), async {
        while !queue.list("s1").unwrap().messages.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("admitted input must leave the execution queue");
    let retained = submit_test_start(
        &service,
        test_session(),
        request.clone(),
        Some("durable-original"),
    )
    .await
    .unwrap();
    assert_eq!(retained, first);
    assert_eq!(execution.stream_requests.lock().unwrap().len(), 2);
    sqlx::query("DROP TRIGGER reject_projection")
        .execute(talos_store::test_fixtures::pool(&execution_journal(
            &execution,
        )))
        .await
        .unwrap();
    wait_for_stream_requests(execution.as_ref(), 2).await;
    wait_for_canonical_terminal(&execution).await;
    sqlx::query("DROP TRIGGER reject_usage")
        .execute(talos_store::test_fixtures::pool(&execution_journal(
            &execution,
        )))
        .await
        .unwrap();
    // Both the original projection and its usage recover without a new request.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let recorded = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM turn_usage WHERE session_id='s1' AND turn_id=?)",
            )
            .bind(&first.turn_id)
            .fetch_one(talos_store::test_fixtures::pool(&execution_journal(
                &execution,
            )))
            .await
            .unwrap();
            if recorded {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("failed usage settlement should retry");
    let replay = submit_test_start(&service, test_session(), request, Some("durable-original"))
        .await
        .unwrap();
    assert_eq!(replay.turn_id, first.turn_id);
    assert_eq!(replay.request_id, first.request_id);
    assert_eq!(execution.stream_requests.lock().unwrap().len(), 2);
    let facts = journal.terminal_events("s1", None, 256).await.unwrap();
    assert!(facts
        .iter()
        .any(|(_, event)| event.identity.turn_id == first.turn_id
            && matches!(event.payload, CanonicalAgentEventPayload::TurnCompleted(_))));
}

#[tokio::test]
async fn lost_commit_confirmation_retains_queue_identity_until_execution_replay() {
    disconnected_dispatch(crate::test_runtime::AdmissionFault::AfterCommit).await;
}

#[tokio::test]
async fn unknown_commit_not_received_retries_original_queue_identity() {
    disconnected_dispatch(crate::test_runtime::AdmissionFault::BeforeCommit).await;
}

async fn disconnected_dispatch(fault: crate::test_runtime::AdmissionFault) {
    let committed = matches!(fault, crate::test_runtime::AdmissionFault::AfterCommit);
    let execution = Arc::new(RecordingAgentExecution::default());
    *execution.admission_fault.lock().unwrap() = fault;
    let (service, _, store, queue) = test_service(execution.clone()).await;
    create_test_session_record(&service, store.clone()).await;
    let first = queue
        .add("s1", test_user_input("original queued input"))
        .unwrap()
        .messages[0]
        .id
        .clone();
    let journal = execution.execution_store.lock().unwrap().clone().unwrap();
    let error = start_next_queued(&service).await.unwrap_err();
    assert!(agent_protocol::AgentAdmissionUnconfirmed::contains(&error));
    assert!(!queue.is_reserved(&first, "s1").unwrap());
    if committed {
        assert!(queue.list("s1").unwrap().messages.is_empty());
    } else {
        assert!(execution.stream_requests.lock().unwrap().is_empty());
        assert!(journal.session_scope("s1").await.unwrap().is_none());
        assert_eq!(queue.list("s1").unwrap().messages[0].id, first);
        let accepted = start_next_queued(&service).await.unwrap();
        assert_eq!(accepted.message_id.as_ref(), Some(&first));
    }
    wait_for_stream_requests(&execution, 1).await;
    let original = execution.stream_requests.lock().unwrap()[0].clone();
    assert_eq!(original.input.message_id, first);
    tokio::time::timeout(Duration::from_secs(2), async {
        while journal
            .settlement(&original.context.identity())
            .await
            .unwrap()
            .is_none()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    service.reconcile_execution_events("s1").await.unwrap();
    assert_eq!(
        start_next_queued(&service).await.unwrap_err().error_code(),
        talos_error::ErrorCode::InvalidRequest
    );
    let page = journal
        .read_events(agent_protocol::AgentSessionEventsParams {
            session: journal.session_scope("s1").await.unwrap().unwrap(),
            after_cursor: None,
            limit: 256,
        })
        .await
        .unwrap();
    let commands: Vec<_> = page
        .events
        .into_iter()
        .filter_map(|fact| fact.command.map(|command| command.idempotency_key))
        .collect();
    assert_eq!(commands, vec![format!("queued:{first}")]);
    assert_eq!(execution.stream_requests.lock().unwrap().len(), 1);
    assert_eq!(
        journal
            .terminal_events("s1", None, 256)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(queue.list("s1").unwrap().messages.is_empty());
}

#[tokio::test]
async fn unknown_command_replays_execution_admission_before_rebuilding_input() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _, store, _) = test_service_with_storage(
        execution.clone(),
        Arc::new(RecordingAgentCoordinator),
        storage.clone(),
    )
    .await;
    *execution.admission_fault.lock().unwrap() = crate::test_runtime::AdmissionFault::AfterCommit;
    create_test_session_record(&service, store.clone()).await;
    let request = StartTurnRequest {
        provider_kind: Some(talos_types::AgentProviderKind::Kernel),
        git_placement: None,
        node_id: None,
        session_id: "s1".into(),
        input: test_user_input("same original request"),
        model_selection: None,
        user_permission_mode: None,
        project_id: None,
        current_directory: None,
        client_request_id: Some("expired-unknown".into()),
    };
    let error = submit_test_start(
        &service,
        test_session(),
        request.clone(),
        Some("expired-unknown"),
    )
    .await
    .unwrap_err();
    assert!(agent_protocol::AgentAdmissionUnconfirmed::contains(&error));
    wait_for_stream_requests(&execution, 1).await;
    let original = execution.stream_requests.lock().unwrap()[0].clone();
    let journal = execution.execution_store.lock().unwrap().clone().unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while journal
            .settlement(&original.context.identity())
            .await
            .unwrap()
            .is_none()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    // No background reconcile ran: this retry itself must find the original execution receipt.
    let replay = submit_test_start(&service, test_session(), request, Some("expired-unknown"))
        .await
        .unwrap();
    assert_eq!(replay.turn_id, original.context.turn_id);
    assert_eq!(
        replay.message_id.as_deref(),
        Some(original.input.message_id.as_str())
    );
    assert_eq!(execution.stream_requests.lock().unwrap().len(), 1);
}
