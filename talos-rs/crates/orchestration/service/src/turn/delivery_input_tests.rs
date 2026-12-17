use super::*;
use crate::automation::goal_loop::{AutomationCaller, AutomationSkillResolver};
use crate::turn::service::TurnSubmission;
use talos_agent_api::AgentTurnRef;
use talos_store::automation::goal_loop::DatabaseAutomationStore;
use talos_types::{
    AgentCaller, AutomationAction, AutomationMode, GoalAction, LoopAction, LoopSchedule,
    SessionForkRequest, UserActionResponse,
};

struct TestDeliverySkills;
impl AutomationSkillResolver for TestDeliverySkills {
    fn resolve<'a>(
        &'a self,
        _: &'a SessionRecord,
        mode: AutomationMode,
    ) -> futures_util::future::BoxFuture<'a, TalosResult<talos_types::SkillSelector>> {
        Box::pin(async move {
            Ok(talos_types::SkillSelector::selection(
                mode.skill_name(),
                format!("/verified-system/{}/SKILL.md", mode.skill_name()),
            ))
        })
    }
}

async fn prepare_service_delivery(
    service: &TurnService,
    journal: &talos_agent_store::WorkerExecutionStore,
    session: &SessionRecord,
    delivery_id: &str,
    input: &AgentUserInput,
) -> TalosResult<PreparedTurnSubmission> {
    let base_context = service
        .execution
        .sessions
        .build_agent_context(session, AgentTurnRef::new(&session.id, "prepare"))
        .await?;
    let prepared_worker = match journal
        .prepare_delivery_admission(
            delivery_id,
            &session.user_id,
            true,
            false,
            Ok(talos_agent_store::WorkerDeliveryPreparedContext {
                history_cursor: base_context.history_cursor,
                project_id: base_context.project_id,
                working_directory: base_context.working_directory,
                environment: base_context.environment,
                model: base_context.model,
                model_selection: base_context.model_selection,
                permission_mode: base_context.permission_mode,
            }),
        )
        .await?
    {
        talos_agent_store::WorkerDeliveryPreparationOutcome::Ready(prepared) => prepared,
        _ => {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "Expected prepared delivery admission.",
            ))
        }
    };
    let request_hash =
        crate::turn::turn_submission_hash(&session.id, input, None, Some(delivery_id))?;
    let now_ms = prepared_worker.prepared_at * 1_000;
    let talos_store::session::IdempotencyReservation::Reserved(command) = service
        .execution
        .reserve_command(talos_store::session::CommandReservation {
            session_id: session.id.clone(),
            command: talos_store::session::IdempotentCommand::TurnSubmission,
            idempotency_key: prepared_worker.command.idempotency_key.clone(),
            request_hash,
            request_id: prepared_worker.command.request_id.clone(),
            turn_id: prepared_worker.turn_id.clone(),
            message_id: prepared_worker.input_id.clone(),
            lease_id: format!("lease_{}", uuid::Uuid::new_v4().simple()),
            now: now_ms,
            lease_expires_at: now_ms + 30_000,
            record_expires_at: Some(now_ms + 86_400_000),
        })
        .await?
    else {
        return Err(TalosError::new(
            talos_error::ErrorCode::Conflict,
            "Expected fresh command lease.",
        ));
    };
    Ok(PreparedTurnSubmission {
        request_id: command.request_id.clone(),
        turn_id: command.turn_id.clone(),
        message_id: command.message_id.clone(),
        delivery_input: Some(delivery_id.to_owned()),
        command: Some(command),
    })
}

async fn submit_delivery(
    service: &TurnService,
    journal: &talos_agent_store::WorkerExecutionStore,
    session: SessionRecord,
    delivery_id: String,
    input: AgentUserInput,
) -> TalosResult<talos_types::StartTurnResponse> {
    let prepared =
        Some(prepare_service_delivery(service, journal, &session, &delivery_id, &input).await?);
    service
        .submit_turn(
            session,
            TurnSubmission {
                origin: None,
                delivery_input: Some(delivery_id),
                queue_message_id: None,
                input,
                retry_of_message_id: None,
                git_placement: None,
            },
            None,
            prepared,
            None,
        )
        .await
}

async fn submit_delivery_raw(
    service: &TurnService,
    session: SessionRecord,
    delivery_id: String,
    input: AgentUserInput,
) -> TalosResult<talos_types::StartTurnResponse> {
    service
        .submit_turn(
            session,
            TurnSubmission {
                origin: None,
                delivery_input: Some(delivery_id),
                queue_message_id: None,
                input,
                retry_of_message_id: None,
                git_placement: None,
            },
            None,
            None,
            None,
        )
        .await
}

async fn seed_worker_turn_in_journal(
    service: &TurnService,
    store: &DatabaseSessionStore,
    journal: &talos_agent_store::WorkerExecutionStore,
    session: &SessionRecord,
    ids: (&str, &str),
    text: &str,
    cancelled: bool,
) {
    let (turn_id, message_id) = ids;
    let identity = AgentTurnRef::new(&session.id, turn_id);
    let input =
        crate::turn::completed_agent_user_input(turn_id, message_id, test_user_input(text), 1)
            .unwrap();
    let mut events =
        crate::test_support::canonical_user_admission(identity.clone(), input, 1, true);
    let seq = events.last().unwrap().sequence + 1;
    events.push(crate::test_support::canonical_event(
        identity,
        seq,
        2,
        if cancelled {
            talos_agent_api::AgentEventPayload::TurnFailed(talos_agent_api::AgentTurnFailed {
                error: TalosError::new(talos_error::ErrorCode::Cancelled, "User cancelled")
                    .to_api_error(),
                retryable: false,
            })
        } else {
            talos_agent_api::AgentEventPayload::TurnCompleted(talos_agent_api::AgentTurnCompleted {
                stop_reason: talos_agent_api::AgentStopReason::EndTurn,
            })
        },
    ));
    crate::test_worker::seed_worker_events(
        service.execution.sessions.as_ref(),
        store,
        journal,
        events,
        None,
    )
    .await;
    service.reconcile_worker_events(&session.id).await.unwrap();
}

async fn reserve_worker_delivery(
    journal: &talos_agent_store::WorkerExecutionStore,
    session: &SessionRecord,
    client_request_id: &str,
    text: &str,
) -> String {
    journal
        .reserve_delivery(
            &talos_agent_store::WorkerDeliveryReservationRequest {
                requester: talos_agent_store::WorkerDeliveryRequester::Client {
                    user_id: session.user_id.clone(),
                    client_request_id: client_request_id.into(),
                },
                target_session_id: session.id.clone(),
                input: talos_agent_store::WorkerDeliveryInput::Text { text: text.into() },
                authorization_boundary: None,
            },
            talos_agent_store::WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap()
        .delivery_id
}

#[tokio::test]
async fn delivery_turn_bypasses_normalization_and_queue_fallback_and_blocks_automation() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let execution = Arc::new(RecordingAgentExecution::default());
    execution.hold_provider.store(true, Ordering::SeqCst);
    let (service, timeline, store, queue) = test_service_with_storage(
        execution.clone(),
        Arc::new(RecordingAgentCoordinator),
        storage.clone(),
    )
    .await;
    create_test_session_record(store.clone()).await;
    service
        .install_automation(
            DatabaseAutomationStore::new(storage.clone()),
            Arc::new(TestDeliverySkills),
        )
        .unwrap();

    let journal = execution.worker_store.lock().unwrap().clone().unwrap();
    let session = test_session();
    seed_worker_turn_in_journal(
        &service,
        &store,
        &journal,
        &session,
        ("seed-t1", "seed-m1"),
        "seed",
        false,
    )
    .await;
    let delivery_text = "/goal Keep executing forever";
    let delivery_id = reserve_worker_delivery(&journal, &session, "cli-req-1", delivery_text).await;

    // Seed a queued user message so we prove shared queue fallback/ack cannot claim the delivery.
    let queued = queue.add("s1", test_user_input("queued-human")).unwrap();
    assert_eq!(queued.messages.len(), 1);
    let queued_id = queued.messages[0].id.clone();

    // Submit a delivery whose text starts with `/goal ...`.
    let accepted = submit_delivery(
        &service,
        &journal,
        session,
        delivery_id.clone(),
        test_user_input(delivery_text),
    )
    .await
    .unwrap();
    assert_eq!(accepted.message_id.as_deref(), Some(delivery_id.as_str()));

    execution.provider_reached.notified().await;
    // Shared queue item stays untouched during delivery admission and live projection.
    assert_eq!(queue.list("s1").unwrap().messages.len(), 1);
    queue.delete("s1", &queued_id).unwrap();
    execution.provider_release.notify_one();

    // Wait until settlement finishes cleanly.
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.get_agent_active_turn("s1").await.unwrap().is_some()
            || !store
                .pending_worker_settlements("s1")
                .await
                .unwrap()
                .is_empty()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let recorded = execution.stream_requests.lock().unwrap()[0].clone();
    assert_eq!(
        recorded.delivery_input.as_deref(),
        Some(delivery_id.as_str())
    );
    assert_eq!(recorded.automation_origin, None);
    assert_eq!(recorded.input.message_id, delivery_id);
    // Normalization must NOT inject `goal` SkillSelection into a delivery Turn.
    assert!(recorded.input.blocks.iter().all(|block| !matches!(
        &block.content,
        talos_agent_api::AgentMessageBlockContent::UserContent(
            AgentUserContent::SkillSelection { .. }
        )
    )));

    // No MissingRegistration warning notice was published on the delivery Turn.
    let events = timeline.list_events_after("s1", None, 100).await.unwrap();
    assert!(events.iter().all(|event| {
        !matches!(
            event.event,
            talos_agent_api::TimelineEventPayload::SystemNotice(_)
        )
    }));

    // Internal history identity is preserved; public SessionHistoryTurn does not expose it.
    let turn_ref = AgentTurnRef::new("s1", &accepted.turn_id);
    assert_eq!(
        store
            .read_delivery_input_ids(std::slice::from_ref(&turn_ref))
            .await
            .unwrap(),
        vec![(turn_ref.clone(), delivery_id)]
    );
    let history = crate::SessionHistoryService::new(timeline)
        .read("s1", None, None)
        .await
        .unwrap();
    assert_eq!(history.data.len(), 2);
    assert_eq!(history.data[1].automation_input, None);
    let history_json = serde_json::to_value(&history.data[1]).unwrap();
    assert!(history_json.get("deliveryInput").is_none());
}

#[tokio::test]
async fn delivery_turn_cannot_activate_or_mutate_automation_tools() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let execution = Arc::new(RecordingAgentExecution::default());
    execution.hold_provider.store(true, Ordering::SeqCst);
    let (service, _timeline, store, _queue) = test_service_with_storage(
        execution.clone(),
        Arc::new(RecordingAgentCoordinator),
        storage.clone(),
    )
    .await;
    create_test_session_record(store.clone()).await;
    service
        .install_automation(
            DatabaseAutomationStore::new(storage.clone()),
            Arc::new(TestDeliverySkills),
        )
        .unwrap();

    let journal = execution.worker_store.lock().unwrap().clone().unwrap();
    let session = test_session();
    seed_worker_turn_in_journal(
        &service,
        &store,
        &journal,
        &session,
        ("seed-t1", "seed-m1"),
        "seed",
        false,
    )
    .await;
    let delivery_id = reserve_worker_delivery(&journal, &session, "cli-req-tool", "do work").await;

    let accepted = submit_delivery(
        &service,
        &journal,
        session,
        delivery_id,
        test_user_input("do work"),
    )
    .await
    .unwrap();
    execution.provider_reached.notified().await;

    let automation = service.installed_automation().unwrap();
    let caller = AgentCaller {
        session_id: "s1".into(),
        turn_id: accepted.turn_id.clone(),
        agent_id: test_session().agent_id,
    };

    // Read-only Goal/Loop inspection remains permitted.
    automation
        .execute(
            &test_session(),
            AutomationAction::Goal {
                action: GoalAction::Read {},
            },
            AutomationCaller::Model {
                caller: &caller,
                call_id: "call-read",
            },
        )
        .await
        .unwrap();

    // Goal/Loop creation or mutation from a delivery Turn is denied.
    let create_goal = automation
        .execute(
            &test_session(),
            AutomationAction::Goal {
                action: GoalAction::Create {
                    objective: "hijack".into(),
                    token_budget: None,
                },
            },
            AutomationCaller::Model {
                caller: &caller,
                call_id: "call-goal",
            },
        )
        .await
        .unwrap_err();
    assert!(create_goal.is_code(talos_error::ErrorCode::PermissionDenied));

    let create_loop = automation
        .execute(
            &test_session(),
            AutomationAction::Loop {
                action: LoopAction::Create {
                    prompt: "hijack".into(),
                    schedule: LoopSchedule::FixedInterval { minutes: 5 },
                },
            },
            AutomationCaller::Model {
                caller: &caller,
                call_id: "call-loop",
            },
        )
        .await
        .unwrap_err();
    assert!(create_loop.is_code(talos_error::ErrorCode::PermissionDenied));

    execution.provider_release.notify_one();
}

#[tokio::test]
async fn active_delivery_turn_with_malformed_command_allows_queue_validation_and_goal_resume() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let execution = Arc::new(RecordingAgentExecution::default());
    execution.hold_provider.store(true, Ordering::SeqCst);
    let (service, _timeline, store, _queue) = test_service_with_storage(
        execution.clone(),
        Arc::new(RecordingAgentCoordinator),
        storage.clone(),
    )
    .await;
    create_test_session_record(store.clone()).await;
    service
        .install_automation(
            DatabaseAutomationStore::new(storage.clone()),
            Arc::new(TestDeliverySkills),
        )
        .unwrap();

    let journal = execution.worker_store.lock().unwrap().clone().unwrap();
    let session = test_session();
    seed_worker_turn_in_journal(
        &service,
        &store,
        &journal,
        &session,
        ("seed-t1", "seed-m1"),
        "seed",
        false,
    )
    .await;

    let paused_at =
        chrono::Utc::now().timestamp() - talos_types::AUTOMATION_INITIAL_DELAY_SECONDS - 10;
    store
        .automation_store()
        .create_goal(
            &talos_types::SessionGoal {
                id: "g-paused".into(),
                session_id: session.id.clone(),
                objective: "Resume after delivery".into(),
                objective_revision: 1,
                status: talos_types::GoalStatus::Paused,
                pause_reason: Some(talos_types::GoalPauseReason::UserPaused),
                reason: None,
                token_budget: None,
                tokens_used: 0,
                latest_turn_id: None,
                completion_evidence: None,
                created_at: paused_at,
                updated_at: paused_at,
            },
            None,
        )
        .await
        .unwrap();

    let delivery_text = "/loop edit";
    let delivery_id =
        reserve_worker_delivery(&journal, &session, "cli-req-malformed-cmd", delivery_text).await;
    submit_delivery(
        &service,
        &journal,
        session.clone(),
        delivery_id,
        test_user_input(delivery_text),
    )
    .await
    .unwrap();
    execution.provider_reached.notified().await;

    let automation = service.installed_automation().unwrap();
    let resumed = automation
        .execute(
            &session,
            AutomationAction::Goal {
                action: GoalAction::Resume {
                    goal_id: "g-paused".into(),
                },
            },
            AutomationCaller::User,
        )
        .await
        .unwrap();
    assert_eq!(
        resumed.snapshot.goal.unwrap().status,
        talos_types::GoalStatus::Active
    );

    automation
        .execute(
            &session,
            AutomationAction::Goal {
                action: GoalAction::Clear {
                    goal_id: "g-paused".into(),
                },
            },
            AutomationCaller::User,
        )
        .await
        .unwrap();
    automation
        .validate_user_input(&session.id, &test_user_input("/loop Check CI"), None)
        .await
        .unwrap();
    automation
        .validate_user_input(&session.id, &test_user_input("/goal Start new goal"), None)
        .await
        .unwrap();

    execution.provider_release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.get_agent_active_turn("s1").await.unwrap().is_some()
            || !store
                .pending_worker_settlements("s1")
                .await
                .unwrap()
                .is_empty()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn turn_service_rejects_dual_origin_queue_retry_and_skill_misuse_for_deliveries() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _timeline, store, _queue) = test_service_with_storage(
        execution.clone(),
        Arc::new(RecordingAgentCoordinator),
        storage.clone(),
    )
    .await;
    create_test_session_record(store).await;

    // 1. Dual origin rejected.
    let err = service
        .submit_turn(
            test_session(),
            TurnSubmission {
                queue_message_id: None,
                origin: Some(talos_types::AutomationTurnOrigin::Goal {
                    goal_id: "g".into(),
                    objective_revision: 1,
                }),
                delivery_input: Some("d1".into()),
                input: test_user_input("hi"),
                retry_of_message_id: None,
                git_placement: None,
            },
            None,
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::InvalidRequest));

    // 2. Shared queue message_id with delivery_input rejected.
    let err = service
        .submit_turn(
            test_session(),
            TurnSubmission {
                queue_message_id: Some("qmsg-1".into()),
                origin: None,
                delivery_input: Some("d1".into()),
                input: test_user_input("hi"),
                retry_of_message_id: None,
                git_placement: None,
            },
            None,
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::InvalidRequest));

    // 3. Retry with delivery_input rejected.
    let err = service
        .submit_turn(
            test_session(),
            TurnSubmission {
                queue_message_id: None,
                origin: None,
                delivery_input: Some("d1".into()),
                input: test_user_input("hi"),
                retry_of_message_id: Some("old-msg".into()),
                git_placement: None,
            },
            None,
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::InvalidRequest));

    // 4. Prepared message_id mismatch rejected.
    let err = service
        .submit_turn(
            test_session(),
            TurnSubmission {
                queue_message_id: None,
                origin: None,
                delivery_input: Some("d1".into()),
                input: test_user_input("hi"),
                retry_of_message_id: None,
                git_placement: None,
            },
            None,
            Some(PreparedTurnSubmission {
                request_id: "r1".into(),
                turn_id: "t1".into(),
                message_id: "wrong-id".into(),
                delivery_input: Some("d1".into()),
                command: None,
            }),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::InvalidRequest));

    // 5. Empty delivery_input rejected.
    let err = submit_delivery_raw(
        &service,
        test_session(),
        "   ".into(),
        test_user_input("hi"),
    )
    .await
    .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::InvalidRequest));

    // 6. Goal/Loop SkillSelection rejected.
    let err = submit_delivery_raw(
        &service,
        test_session(),
        "d1".into(),
        AgentUserInput {
            content: vec![
                AgentUserContent::Text { text: "hi".into() },
                AgentUserContent::SkillSelection {
                    name: "loop".into(),
                    path: "/system/loop/SKILL.md".into(),
                },
            ],
        },
    )
    .await
    .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::InvalidRequest));

    // 7. UserActionResponse rejected.
    let err = submit_delivery_raw(
        &service,
        test_session(),
        "d1".into(),
        AgentUserInput {
            content: vec![AgentUserContent::UserActionResponse {
                action_id: "act-1".into(),
                response: UserActionResponse::SandboxApproval(
                    talos_types::SandboxApprovalDecision::AllowOnce,
                ),
            }],
        },
    )
    .await
    .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::InvalidRequest));

    // 8. Driver::start directly rejects dual origins.
    let err = service
        .execution
        .start(
            AgentTurnRef::new("s1", "t-driver"),
            async { unreachable!("must reject before prepare") },
            None,
            Some(talos_types::AutomationTurnOrigin::Goal {
                goal_id: "g".into(),
                objective_revision: 1,
            }),
            Some("d1".into()),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::InvalidRequest));

    assert!(execution.stream_requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rebuild_and_fork_preserve_delivery_identity_without_replaying_provider() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    run_test_migrations(storage.pool()).await;
    let store = Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap());
    let execution = Arc::new(RecordingAgentExecution::default());
    let (coordinator, journal) = crate::test_worker::durable_with_provider_and_fault(
        Arc::new(RecordingAgentCoordinator),
        RecordingProvider::new(execution.clone()),
        execution.admission_fault.clone(),
    )
    .await;
    *execution.worker_store.lock().unwrap() = Some(journal.clone());

    let profile_store: Arc<dyn ProfileStore> = Arc::new(DatabaseProfileStore::new(&storage));
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    let config = test_config();
    let sessions = Arc::new(crate::session::SessionService::new(
        store.clone(),
        Arc::new(StorageProjectStore::new(storage.clone()).await.unwrap()),
        config.clone(),
        crate::test_support::with_environment(coordinator.clone(), config.clone()).await,
    ));
    let queue = SessionMessageQueueService::new(10).unwrap();
    let turn_service = TurnService::new(
        AgentExecutionDriver::new(coordinator, store.clone(), event_service, sessions.clone()),
        profile_store,
        queue,
        config,
        Arc::new(agent_protocol::NodeAdmissionGates::default()),
    );
    create_test_session_record(store.clone()).await;
    let session = test_session();
    seed_worker_turn_in_journal(
        &turn_service,
        &store,
        &journal,
        &session,
        ("seed-t1", "seed-m1"),
        "seed",
        false,
    )
    .await;
    let delivery_id =
        reserve_worker_delivery(&journal, &session, "cli-req-rebuild", "hello from delivery").await;

    let accepted = submit_delivery(
        &turn_service,
        &journal,
        session,
        delivery_id.clone(),
        test_user_input("hello from delivery"),
    )
    .await
    .unwrap();
    wait_for_stream_requests(&execution, 1).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.get_agent_active_turn("s1").await.unwrap().is_some()
            || !store
                .pending_worker_settlements("s1")
                .await
                .unwrap()
                .is_empty()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // Corrupt derived projection and rebuild via TurnService::rebuild_session_view.
    sqlx::query("DELETE FROM agent_events WHERE session_id='s1' AND turn_id=? AND sequence=2")
        .bind(&accepted.turn_id)
        .execute(storage.pool())
        .await
        .unwrap();
    turn_service
        .rebuild_session_view(&test_session())
        .await
        .unwrap();

    let source_turn = AgentTurnRef::new("s1", &accepted.turn_id);
    assert_eq!(
        store
            .read_delivery_input_ids(std::slice::from_ref(&source_turn))
            .await
            .unwrap(),
        vec![(source_turn.clone(), delivery_id.clone())]
    );

    // Fork into child session and project fork history.
    let source_record = store.get_session_record("s1").await.unwrap().unwrap();
    let (child_record, cutoff) = sessions
        .publish_fork_worker_copy(
            &source_record,
            &source_record.id,
            false,
            "s1-fork",
            accepted.turn_id.clone(),
        )
        .await
        .unwrap();
    turn_service
        .project_fork_history(&child_record, cutoff)
        .await
        .unwrap();

    let child_turn = AgentTurnRef::new("s1-fork", &accepted.turn_id);
    assert_eq!(
        store
            .read_delivery_input_ids(std::slice::from_ref(&child_turn))
            .await
            .unwrap(),
        vec![(child_turn, delivery_id)]
    );
    assert_eq!(execution.stream_requests.lock().unwrap().len(), 1);
    let _ = SessionForkRequest {
        session_id: "s1".into(),
        at_turn_id: accepted.turn_id,
        request_id: "fork-req".into(),
    };
}

#[tokio::test]
async fn prepared_delivery_preserves_identity_and_releases_lease_on_validation_failure() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _timeline, store, _queue) = test_service_with_storage(
        execution.clone(),
        Arc::new(RecordingAgentCoordinator),
        storage.clone(),
    )
    .await;
    create_test_session_record(store.clone()).await;
    service
        .install_automation(
            DatabaseAutomationStore::new(storage.clone()),
            Arc::new(TestDeliverySkills),
        )
        .unwrap();

    let journal = execution.worker_store.lock().unwrap().clone().unwrap();
    let session = test_session();
    seed_worker_turn_in_journal(
        &service,
        &store,
        &journal,
        &session,
        ("seed-t1", "seed-m1"),
        "seed",
        false,
    )
    .await;
    let delivery_id =
        reserve_worker_delivery(&journal, &session, "cli-req-prep", "prepared text").await;

    let hash = crate::turn::turn_submission_hash(
        &session.id,
        &test_user_input("prepared text"),
        None,
        Some(&delivery_id),
    )
    .unwrap();
    let prepared = match service
        .reserve_turn_submission(
            &session.id,
            Some(("prep-deliv-key", hash.clone())),
            Some(&delivery_id),
            Duration::ZERO,
        )
        .await
        .unwrap()
    {
        StartTurnReservation::Ready(prepared) => prepared,
        StartTurnReservation::Completed(_) => panic!("expected fresh reservation"),
    };
    assert_eq!(prepared.message_id, delivery_id);
    assert_eq!(
        prepared.delivery_input.as_deref(),
        Some(delivery_id.as_str())
    );

    // Trigger failure inside admission_preflight (empty input fails validate_user_input).
    // The CommandLease MUST be released rather than leaking until lease expiry.
    let err = service
        .submit_turn(
            session.clone(),
            TurnSubmission {
                origin: None,
                delivery_input: Some(delivery_id.clone()),
                queue_message_id: None,
                input: AgentUserInput { content: vec![] },
                retry_of_message_id: None,
                git_placement: None,
            },
            None,
            Some(prepared),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::InvalidRequest));

    // Retrying with the same idempotency key succeeds immediately (not Conflict/InProgress).
    let retry_prepared = match service
        .reserve_turn_submission(
            &session.id,
            Some(("prep-deliv-key", hash)),
            Some(&delivery_id),
            Duration::ZERO,
        )
        .await
        .unwrap()
    {
        StartTurnReservation::Ready(prepared) => prepared,
        StartTurnReservation::Completed(_) => panic!("expected fresh reservation after release"),
    };
    service.release_start_turn(retry_prepared).await;

    let worker_prepared = prepare_service_delivery(
        &service,
        &journal,
        &session,
        &delivery_id,
        &test_user_input("prepared text"),
    )
    .await
    .unwrap();
    let prepared_key = worker_prepared
        .command
        .as_ref()
        .unwrap()
        .idempotency_key
        .clone();
    let accepted = service
        .submit_turn(
            session.clone(),
            TurnSubmission {
                origin: None,
                delivery_input: Some(delivery_id.clone()),
                queue_message_id: None,
                input: test_user_input("prepared text"),
                retry_of_message_id: None,
                git_placement: None,
            },
            None,
            Some(worker_prepared),
            None,
        )
        .await
        .unwrap();
    assert_eq!(accepted.message_id.as_deref(), Some(delivery_id.as_str()));
    wait_for_stream_requests(&execution, 1).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.get_agent_active_turn("s1").await.unwrap().is_some()
            || !store
                .pending_worker_settlements("s1")
                .await
                .unwrap()
                .is_empty()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // Non-prepared idempotency hash separates delivery_input from ordinary submissions.
    let err = service
        .submit_turn(
            session,
            TurnSubmission {
                origin: None,
                delivery_input: None,
                queue_message_id: None,
                input: test_user_input("prepared text"),
                retry_of_message_id: None,
                git_placement: None,
            },
            Some(prepared_key),
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::IdempotencyConflict));
}

#[tokio::test]
async fn delivery_completion_preserves_cancelled_dispatch_boundary_and_blocks_auto_dispatch() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _timeline, store, queue) = test_service_with_storage(
        execution.clone(),
        Arc::new(RecordingAgentCoordinator),
        storage.clone(),
    )
    .await;
    create_test_session_record(store.clone()).await;
    service
        .install_automation(
            DatabaseAutomationStore::new(storage.clone()),
            Arc::new(TestDeliverySkills),
        )
        .unwrap();

    let journal = execution.worker_store.lock().unwrap().clone().unwrap();
    let session = test_session();
    seed_worker_turn_in_journal(
        &service,
        &store,
        &journal,
        &session,
        ("turn-cancelled", "msg-cancelled"),
        "cancel me",
        true,
    )
    .await;

    let db = store.automation_store();
    let old = chrono::Utc::now().timestamp() - talos_types::AUTOMATION_INITIAL_DELAY_SECONDS - 10;
    db.create_goal(
        &talos_types::SessionGoal {
            id: "g-active".into(),
            session_id: session.id.clone(),
            objective: "Keep running".into(),
            objective_revision: 1,
            status: talos_types::GoalStatus::Active,
            pause_reason: None,
            reason: None,
            token_budget: None,
            tokens_used: 0,
            latest_turn_id: None,
            completion_evidence: None,
            created_at: old,
            updated_at: old,
        },
        None,
    )
    .await
    .unwrap();
    queue
        .add("s1", test_user_input("queued-after-cancel"))
        .unwrap();

    let automation = service.installed_automation().unwrap();
    assert!(!service.can_auto_dispatch("s1").await.unwrap());
    assert!(automation
        .cancelled_dispatch_boundary("s1")
        .await
        .unwrap()
        .is_some());

    // Execute a delivery Turn to normal completion.
    let delivery_id =
        reserve_worker_delivery(&journal, &session, "cli-req-cancel", "delivery ok").await;
    submit_delivery(
        &service,
        &journal,
        session.clone(),
        delivery_id,
        test_user_input("delivery ok"),
    )
    .await
    .unwrap();
    wait_for_stream_requests(&execution, 1).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.get_agent_active_turn("s1").await.unwrap().is_some()
            || !store
                .pending_worker_settlements("s1")
                .await
                .unwrap()
                .is_empty()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // Cancelled boundary must remain intact: neither Goal nor queued user message may auto-dispatch.
    assert!(!service.can_auto_dispatch("s1").await.unwrap());
    assert!(automation
        .cancelled_dispatch_boundary("s1")
        .await
        .unwrap()
        .is_some());
    assert_eq!(execution.stream_requests.lock().unwrap().len(), 1);
    assert_eq!(queue.list("s1").unwrap().messages.len(), 1);
    assert!(store.get_agent_active_turn("s1").await.unwrap().is_none());

    // A subsequent ordinary (non-delivery) Turn completing clears the boundary.
    seed_worker_turn_in_journal(
        &service,
        &store,
        &journal,
        &session,
        ("turn-ordinary-ok", "msg-ordinary-ok"),
        "ordinary ok",
        false,
    )
    .await;
    assert!(service.can_auto_dispatch("s1").await.unwrap());
    assert!(automation
        .cancelled_dispatch_boundary("s1")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn fork_recovery_with_none_cutoff_does_not_ack_imported_prefix_in_queue() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    run_test_migrations(storage.pool()).await;
    let store = Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap());
    let execution = Arc::new(RecordingAgentExecution::default());
    let (coordinator, journal) = crate::test_worker::durable_with_provider_and_fault(
        Arc::new(RecordingAgentCoordinator),
        RecordingProvider::new(execution.clone()),
        execution.admission_fault.clone(),
    )
    .await;
    *execution.worker_store.lock().unwrap() = Some(journal.clone());

    let profile_store: Arc<dyn ProfileStore> = Arc::new(DatabaseProfileStore::new(&storage));
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    let config = test_config();
    let sessions = Arc::new(crate::session::SessionService::new(
        store.clone(),
        Arc::new(StorageProjectStore::new(storage.clone()).await.unwrap()),
        config.clone(),
        crate::test_support::with_environment(coordinator.clone(), config.clone()).await,
    ));
    let queue = SessionMessageQueueService::new(10).unwrap();
    let turn_service = TurnService::new(
        AgentExecutionDriver::new(coordinator, store.clone(), event_service, sessions.clone()),
        profile_store,
        queue.clone(),
        config,
        Arc::new(agent_protocol::NodeAdmissionGates::default()),
    );
    create_test_session_record(store.clone()).await;

    // Seed a child queue item first so we know its exact message_id, then seed the parent
    // with an ordinary Turn sharing that message_id and fork before projection.
    let child_queue = queue
        .add("s1-fork-crash", test_user_input("child pending"))
        .unwrap();
    let child_msg_id = child_queue.messages[0].id.clone();
    let parent = test_session();
    seed_worker_turn_in_journal(
        &turn_service,
        &store,
        &journal,
        &parent,
        ("parent-t1", &child_msg_id),
        "parent msg",
        false,
    )
    .await;

    let source_record = store.get_session_record("s1").await.unwrap().unwrap();
    let (child_record, _cutoff) = sessions
        .publish_fork_worker_copy(
            &source_record,
            &source_record.id,
            false,
            "s1-fork-crash",
            "parent-t1".into(),
        )
        .await
        .unwrap();

    // Crash recovery calls reconcile_worker_events -> project_worker (cutoff = None).
    // Imported prefix events must NOT acknowledge the child's queued message.
    turn_service
        .reconcile_worker_events(&child_record.id)
        .await
        .unwrap();
    let after = queue.list("s1-fork-crash").unwrap();
    assert_eq!(after.messages.len(), 1);
    assert_eq!(after.messages[0].id, child_msg_id);
    assert_eq!(after.revision, child_queue.revision);
}
