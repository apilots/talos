use super::*;

#[tokio::test]
async fn failed_and_dropped_admission_permit_immediately_allow_next_start_retry_and_compact() {
    use crate::test_support::runtime::AdmissionFault;
    use talos_agent::AgentHarness;

    let harness = build_contention_harness(None).await;

    // 1. Failed admission permit (BeforeCommit) releases SessionGate and Reserved synchronously,
    //    allowing an immediate start_turn on the same session without any delay.
    *harness.execution.admission_fault.lock().unwrap() = AdmissionFault::BeforeCommit;
    let err = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "fails at permit commit"),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::ServiceUnavailable));

    let started = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "immediate next start"),
            None,
        )
        .await
        .expect("immediate start after failed admission permit must succeed");
    wait_for_stream_requests(&harness.execution, 1).await;
    if let Some(waiter) = harness
        .service
        .turns()
        .execution
        .terminal_commit_waiter(&AgentTurnRef::new("s1", &started.turn_id))
    {
        crate::turns::AgentExecutionDriver::wait_for_terminal_commit(waiter)
            .await
            .unwrap();
    }
    wait_gate_idle(&harness.service, "s1").await;

    // 2. Failed turn followed by failed retry permit immediately allows retry, then compact.
    *harness.execution.turn_errors_remaining.lock().unwrap() = 1;
    let failed_turn = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "turn to fail"),
            None,
        )
        .await
        .unwrap();
    wait_for_stream_requests(&harness.execution, 2).await;
    if let Some(waiter) = harness
        .service
        .turns()
        .execution
        .terminal_commit_waiter(&AgentTurnRef::new("s1", &failed_turn.turn_id))
    {
        crate::turns::AgentExecutionDriver::wait_for_terminal_commit(waiter)
            .await
            .unwrap();
    }
    wait_gate_idle(&harness.service, "s1").await;

    let session = harness
        .service
        .sessions()
        .load_record("s1")
        .await
        .unwrap()
        .unwrap();
    *harness.execution.admission_fault.lock().unwrap() = AdmissionFault::BeforeCommit;
    let retry_err = harness
        .service
        .turns()
        .submit_retry(
            &harness.actor,
            session.clone(),
            crate::turns::TurnRetryParams {
                input: test_user_input("retry-fails-permit"),
                client_message_id: "retry-msg-1".into(),
                retry_of_message_id: failed_turn.message_id.clone().unwrap(),
            },
        )
        .await
        .unwrap_err();
    assert!(retry_err.is_code(ErrorCode::ServiceUnavailable));

    let retried = harness
        .service
        .turns()
        .submit_retry(
            &harness.actor,
            session,
            crate::turns::TurnRetryParams {
                input: test_user_input("retry-succeeds"),
                client_message_id: "retry-msg-2".into(),
                retry_of_message_id: failed_turn.message_id.unwrap(),
            },
        )
        .await
        .expect("immediate retry after failed admission permit must succeed");
    wait_for_stream_requests(&harness.execution, 3).await;
    if let Some(waiter) = harness
        .service
        .turns()
        .execution
        .terminal_commit_waiter(&AgentTurnRef::new("s1", &retried.turn_id))
    {
        crate::turns::AgentExecutionDriver::wait_for_terminal_commit(waiter)
            .await
            .unwrap();
    }
    wait_gate_idle(&harness.service, "s1").await;

    // 3. Failed admission permit followed immediately by compact_session succeeds.
    *harness.execution.admission_fault.lock().unwrap() = AdmissionFault::BeforeCommit;
    let err = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "fails before compact"),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::ServiceUnavailable));
    harness
        .service
        .compact_session(&harness.actor, "s1")
        .await
        .expect("immediate compact after failed admission permit must succeed");
    wait_gate_idle(&harness.service, "s1").await;

    // 4. Dropped AgentAdmissionPermit without consuming synchronously removes Reserved from Harness.
    let session_record = harness
        .service
        .sessions()
        .load_record("s1")
        .await
        .unwrap()
        .unwrap();
    let mut context = harness
        .service
        .sessions()
        .build_agent_context(
            &session_record,
            AgentTurnRef::new("s1", "dropped-permit-turn"),
        )
        .await
        .unwrap();
    let saved_scope = harness.journal.session_scope("s1").await.unwrap().unwrap();
    context.session = saved_scope.clone();
    let kernel_harness = harness
        .service
        .turns()
        .execution
        .harness(&talos_agent::ProviderInstanceKey::Shared(
            talos_types::AgentProviderKind::Kernel,
        ))
        .unwrap();
    let cursor = harness
        .journal
        .execution_state(&saved_scope)
        .await
        .unwrap()
        .unwrap()
        .history_cursor;
    context.history_cursor = Some(cursor);
    let mut dropped_params = AgentRunParams {
        session_input: None,
        subagent_limit: None,
        command: None,
        automation_origin: None,
        context,
        input: completed_agent_user_input(
            "dropped-permit-turn",
            "dropped-permit-msg",
            test_user_input("dropped"),
            1,
        )
        .unwrap(),
        intent: agent_protocol::AgentRunIntent::Start,
    };
    let dropped_exec = AgentHarness::start(kernel_harness.as_ref(), dropped_params.clone())
        .await
        .unwrap();
    drop(dropped_exec);
    dropped_params.context.turn_id = "after-drop-turn".into();
    dropped_params.input = completed_agent_user_input(
        "after-drop-turn",
        "after-drop-msg",
        test_user_input("after-drop"),
        1,
    )
    .unwrap();
    let next_exec = AgentHarness::start(kernel_harness.as_ref(), dropped_params)
        .await
        .expect("start immediately after dropping AgentAdmissionPermit must succeed");
    drop(next_exec);

    harness.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn compact_session_holds_session_gate_excluding_start_and_clear_then_hands_off() {
    let harness = build_contention_harness(None).await;
    harness
        .execution
        .hold_compaction
        .store(true, Ordering::SeqCst);

    let compact_task = tokio::spawn({
        let service = harness.service.clone();
        let actor = harness.actor.clone();
        async move { service.compact_session(&actor, "s1").await }
    });
    tokio::time::timeout(
        Duration::from_secs(2),
        harness.execution.compaction_reached.notified(),
    )
    .await
    .expect("compact_session must reach provider compact()");

    assert!(harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "blocked by compact"),
            None,
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(harness
        .service
        .clear_session(&harness.actor, "s1")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert_eq!(harness.execution.stream_requests.lock().unwrap().len(), 0);

    harness.execution.compaction_release.notify_one();
    compact_task.await.unwrap().unwrap();
    wait_gate_idle(&harness.service, "s1").await;

    harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "after compact"),
            None,
        )
        .await
        .expect("start after compact handoff must succeed");
    wait_for_stream_requests(&harness.execution, 1).await;
    harness.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn queue_owned_dispatch_holds_session_gate_excluding_start_and_clear() {
    let harness = build_contention_harness(None).await;
    let session = harness
        .service
        .sessions()
        .load_record("s1")
        .await
        .unwrap()
        .unwrap();

    // 1. advance_queue dispatch holds SessionGate and excludes start/clear.
    *harness.execution.hold_running_turn.lock().unwrap() = true;
    let turn1 = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "turn 1"),
            None,
        )
        .await
        .unwrap();
    wait_for_stream_requests(&harness.execution, 1).await;

    let queued = harness
        .service
        .turns()
        .queue_command(
            &session,
            agent_protocol::QueueCommand::Add(test_user_input("queued-advance")),
        )
        .await
        .unwrap();
    assert!(queued.started.is_none());

    harness
        .execution
        .hold_provider
        .store(true, Ordering::SeqCst);
    *harness.execution.hold_running_turn.lock().unwrap() = false;
    harness.execution.finish_turn.notify_one();

    tokio::time::timeout(
        Duration::from_secs(2),
        harness.execution.provider_reached.notified(),
    )
    .await
    .expect("advance_queue must hold SessionGate while executing queued turn");
    let _ = turn1;

    assert!(harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "blocked by advance_queue"),
            None,
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(harness
        .service
        .clear_session(&harness.actor, "s1")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));

    harness
        .execution
        .hold_provider
        .store(false, Ordering::SeqCst);
    harness.execution.provider_release.notify_one();
    wait_for_stream_requests(&harness.execution, 2).await;
    let second_turn_id = harness.execution.stream_requests.lock().unwrap()[1]
        .context
        .turn_id
        .clone();
    if let Some(waiter) = harness
        .service
        .turns()
        .execution
        .terminal_commit_waiter(&AgentTurnRef::new("s1", &second_turn_id))
    {
        crate::turns::AgentExecutionDriver::wait_for_terminal_commit(waiter)
            .await
            .unwrap();
    }
    wait_gate_idle(&harness.service, "s1").await;

    // 2. start_queued_message holds SessionGate and excludes start/clear.
    //    Start and cancel a turn so a newly queued message stays retained on an idle session.
    *harness.execution.hold_running_turn.lock().unwrap() = true;
    let turn2 = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "turn 2 to cancel"),
            None,
        )
        .await
        .unwrap();
    wait_for_stream_requests(&harness.execution, 3).await;
    let retained = harness
        .service
        .turns()
        .queue_command(
            &session,
            agent_protocol::QueueCommand::Add(test_user_input("queued-manual-start")),
        )
        .await
        .unwrap();
    assert!(retained.started.is_none());
    assert_eq!(retained.queue.messages.len(), 1);
    *harness.execution.hold_running_turn.lock().unwrap() = false;
    assert_eq!(
        harness
            .service
            .cancel_active_turn(&harness.actor, "s1", &turn2.turn_id)
            .await
            .unwrap(),
        talos_agent_api::AgentInterruptOutcome::Cancelled
    );
    wait_gate_idle(&harness.service, "s1").await;

    harness
        .execution
        .hold_provider
        .store(true, Ordering::SeqCst);
    let start_queued_task = tokio::spawn({
        let turns = harness.service.turns().clone();
        let session = session.clone();
        async move {
            turns
                .queue_command(
                    &session,
                    agent_protocol::QueueCommand::Start { message_id: None },
                )
                .await
        }
    });
    tokio::time::timeout(
        Duration::from_secs(2),
        harness.execution.provider_reached.notified(),
    )
    .await
    .expect("start_queued_message must hold SessionGate while executing queued turn");

    assert!(harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "blocked by start_queued_message"),
            None,
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(harness
        .service
        .clear_session(&harness.actor, "s1")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));

    harness
        .execution
        .hold_provider
        .store(false, Ordering::SeqCst);
    harness.execution.provider_release.notify_one();
    let reply = start_queued_task.await.unwrap().unwrap();
    assert!(reply.started.is_some());
    wait_for_stream_requests(&harness.execution, 4).await;
    harness.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn cancel_waiting_and_continuation_serialize_via_session_gate() {
    use talos_agent_api::AgentPendingInput;
    use talos_types::{QuestionAnswer, QuestionParams, UserActionParams, UserActionResponse};

    let harness = build_contention_harness(None).await;
    let session = harness
        .service
        .sessions()
        .load_record("s1")
        .await
        .unwrap()
        .unwrap();

    // Turn 1 settles as WaitingForInput.
    *harness.execution.pending_waiting_input.lock().unwrap() =
        Some(AgentPendingInput::UserAction {
            action: talos_types::PendingUserAction {
                action_id: "act-1".into(),
                call_id: "call-1".into(),
                item_id: None,
                state: talos_types::UserActionState::Pending,
                params: UserActionParams::Question(QuestionParams {
                    header: "Question".into(),
                    question: "Continue?".into(),
                    options: Vec::new(),
                }),
            },
        });
    let turn1 = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "wait 1"),
            None,
        )
        .await
        .unwrap();
    wait_for_stream_requests(&harness.execution, 1).await;
    let turn1_ref = AgentTurnRef::new("s1", &turn1.turn_id);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if harness.journal.active_turn_state("s1").await.unwrap()
                == Some((
                    turn1_ref.clone(),
                    talos_agent_api::ActiveTurnState::WaitingForInput,
                ))
                && harness
                    .service
                    .turns()
                    .execution
                    .terminal_commit_waiter(&turn1_ref)
                    .is_none()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("turn 1 must reach WaitingForInput");
    wait_gate_idle(&harness.service, "s1").await;

    // 1. CancelWaiting holds SessionGate and rejects submit_user_action (Continuation) & dream with ActiveTurnRunning.
    harness
        .execution
        .hold_cancel_waiting
        .store(true, Ordering::SeqCst);
    let cancel_task = tokio::spawn({
        let service = harness.service.clone();
        let actor = harness.actor.clone();
        let turn_id = turn1.turn_id.clone();
        async move { service.cancel_active_turn(&actor, "s1", &turn_id).await }
    });
    tokio::time::timeout(
        Duration::from_secs(2),
        harness.execution.cancel_waiting_reached.notified(),
    )
    .await
    .expect("CancelWaiting must reach provider cancel_waiting");

    let cont_err = harness
        .service
        .turns()
        .submit_user_action(
            session.clone(),
            &turn1.turn_id,
            "act-1",
            UserActionResponse::Question(QuestionAnswer::FreeForm { text: "yes".into() }),
            None,
        )
        .await
        .unwrap_err();
    assert!(
        cont_err.is_code(ErrorCode::ActiveTurnRunning),
        "expected ActiveTurnRunning, got {cont_err:?}"
    );
    let scope = harness
        .service
        .sessions()
        .build_agent_session_context(&session)
        .await
        .unwrap();
    let dream_err = harness
        .service
        .turns()
        .form_dream_memory(agent_protocol::DreamMemoryParams {
            session: scope,
            after_cursor: None,
            managed: false,
            acknowledge: false,
        })
        .await
        .unwrap_err();
    assert!(
        dream_err.is_code(ErrorCode::ActiveTurnRunning),
        "expected ActiveTurnRunning, got {dream_err:?}"
    );

    harness
        .execution
        .hold_cancel_waiting
        .store(false, Ordering::SeqCst);
    harness.execution.cancel_waiting_release.notify_one();
    assert_eq!(
        cancel_task.await.unwrap().unwrap(),
        talos_agent_api::AgentInterruptOutcome::Cancelled
    );
    wait_gate_idle(&harness.service, "s1").await;

    // 2. Continuation holding SessionGate rejects CancelWaiting with ActiveTurnRunning.
    *harness.execution.pending_waiting_input.lock().unwrap() =
        Some(AgentPendingInput::UserAction {
            action: talos_types::PendingUserAction {
                action_id: "act-2".into(),
                call_id: "call-2".into(),
                item_id: None,
                state: talos_types::UserActionState::Pending,
                params: UserActionParams::Question(QuestionParams {
                    header: "Question".into(),
                    question: "Continue 2?".into(),
                    options: Vec::new(),
                }),
            },
        });
    let turn2 = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "wait 2"),
            None,
        )
        .await
        .unwrap();
    wait_for_stream_requests(&harness.execution, 2).await;
    let turn2_ref = AgentTurnRef::new("s1", &turn2.turn_id);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if harness.journal.active_turn_state("s1").await.unwrap()
                == Some((
                    turn2_ref.clone(),
                    talos_agent_api::ActiveTurnState::WaitingForInput,
                ))
                && harness
                    .service
                    .turns()
                    .execution
                    .terminal_commit_waiter(&turn2_ref)
                    .is_none()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("turn 2 must reach WaitingForInput");
    wait_gate_idle(&harness.service, "s1").await;

    harness
        .barriers
        .require_gate_reserved
        .store(true, Ordering::SeqCst);
    *harness
        .barriers
        .pause_read_state_for_session
        .lock()
        .unwrap() = Some("s1".into());
    let cont_task = tokio::spawn({
        let turns = harness.service.turns().clone();
        let session = session.clone();
        let turn_id = turn2.turn_id.clone();
        async move {
            turns
                .submit_user_action(
                    session,
                    &turn_id,
                    "act-2",
                    UserActionResponse::Question(QuestionAnswer::FreeForm {
                        text: "resume".into(),
                    }),
                    None,
                )
                .await
        }
    });
    tokio::time::timeout(
        Duration::from_secs(2),
        harness.barriers.read_state_entered.notified(),
    )
    .await
    .expect("Continuation must hold SessionGate during preparation");

    let cancel_err = harness
        .service
        .cancel_active_turn(&harness.actor, "s1", &turn2.turn_id)
        .await
        .unwrap_err();
    assert!(
        cancel_err.is_code(ErrorCode::ActiveTurnRunning),
        "expected ActiveTurnRunning, got {cancel_err:?}"
    );

    harness.barriers.read_state_release.notify_one();
    cont_task.await.unwrap().unwrap();
    wait_for_stream_requests(&harness.execution, 3).await;
    harness.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn cancellation_cleanup_handoff_excludes_until_gate_release_then_allows_next_start() {
    let hook_entered = Arc::new(Notify::new());
    let hook_release = Arc::new(Notify::new());
    let pause_turn_id = Arc::new(Mutex::new(Option::<String>::None));

    let gate_hook = Arc::new({
        let entered = hook_entered.clone();
        let release = hook_release.clone();
        let pause_turn_id = pause_turn_id.clone();
        move |identity: &AgentTurnRef| -> agent_protocol::AgentFuture<'static, ()> {
            let should_pause =
                pause_turn_id.lock().unwrap().as_deref() == Some(identity.turn_id.as_str());
            let entered = entered.clone();
            let release = release.clone();
            Box::pin(async move {
                if should_pause {
                    entered.notify_one();
                    release.notified().await;
                }
            })
        }
    });

    let harness = build_contention_harness(Some(gate_hook)).await;
    *harness.execution.hold_running_turn.lock().unwrap() = true;
    let first = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "cancel me"),
            None,
        )
        .await
        .unwrap();
    wait_for_stream_requests(&harness.execution, 1).await;
    *pause_turn_id.lock().unwrap() = Some(first.turn_id.clone());

    let cancel_task = tokio::spawn({
        let service = harness.service.clone();
        let actor = harness.actor.clone();
        let turn_id = first.turn_id.clone();
        async move { service.cancel_active_turn(&actor, "s1", &turn_id).await }
    });
    tokio::time::timeout(Duration::from_secs(2), hook_entered.notified())
        .await
        .expect("cancelled turn must reach SessionGate release barrier");

    assert!(harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "blocked before cancellation handoff"),
            None,
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));

    hook_release.notify_one();
    assert_eq!(
        cancel_task.await.unwrap().unwrap(),
        talos_agent_api::AgentInterruptOutcome::Cancelled
    );
    wait_gate_idle(&harness.service, "s1").await;

    *harness.execution.hold_running_turn.lock().unwrap() = false;
    harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "after cancellation handoff"),
            None,
        )
        .await
        .expect("start after cancellation cleanup handoff must succeed");
    wait_for_stream_requests(&harness.execution, 2).await;
    harness.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn unconfirmed_maintenance_cleanup_marks_session_gate_and_persists_across_restart() {
    let harness = build_contention_harness(None).await;
    harness
        .execution
        .unconfirmed_clear
        .store(true, Ordering::SeqCst);

    let err = harness
        .service
        .clear_session(&harness.actor, "s1")
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::RunCleanupUnconfirmed));

    // Subsequent Turn, clear, and dream memory fail at SessionGate with RunCleanupUnconfirmed
    // without entering Provider execution.
    let start_err = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "blocked by unconfirmed clear"),
            None,
        )
        .await
        .unwrap_err();
    assert!(
        start_err.is_code(ErrorCode::RunCleanupUnconfirmed),
        "expected RunCleanupUnconfirmed, got {start_err:?}"
    );
    assert_eq!(harness.execution.stream_requests.lock().unwrap().len(), 0);

    let clear_err = harness
        .service
        .clear_session(&harness.actor, "s1")
        .await
        .unwrap_err();
    assert!(
        clear_err.is_code(ErrorCode::RunCleanupUnconfirmed),
        "expected RunCleanupUnconfirmed, got {clear_err:?}"
    );

    let session = harness
        .service
        .sessions()
        .load_record("s1")
        .await
        .unwrap()
        .unwrap();
    let scope = harness
        .service
        .sessions()
        .build_agent_session_context(&session)
        .await
        .unwrap();
    let dream_err = harness
        .service
        .turns()
        .form_dream_memory(agent_protocol::DreamMemoryParams {
            session: scope.clone(),
            after_cursor: None,
            managed: false,
            acknowledge: false,
        })
        .await
        .unwrap_err();
    assert!(
        dream_err.is_code(ErrorCode::RunCleanupUnconfirmed),
        "expected RunCleanupUnconfirmed, got {dream_err:?}"
    );

    // Restart with the same on-disk SessionGate root preserves RunCleanupUnconfirmed on disk.
    let restarted_gate = SessionGate::new(harness.gate_dir.clone());
    assert!(restarted_gate
        .reserve_turn_ingress(
            &AgentTurnRef::new("s1", "after-restart"),
            crate::turns::session_gate::RunAdmission::NewTurn
        )
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));
    assert!(restarted_gate
        .reserve_maintenance_ingress("s1")
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));

    // Also verify uncleaned on-disk active Turn marker across restart blocks new Turn with
    // RunCleanupUnconfirmed while held, and recovers once idle reconciliation runs.
    let recovery_dir = tempfile::tempdir().unwrap();
    let gate_root = recovery_dir.path().join("gate");
    let locks_root = recovery_dir.path().join("locks");
    let initial_gate = SessionGate::new(gate_root.clone());
    let peer = uuid::Uuid::new_v4().to_string();
    let crashed_turn = AgentTurnRef::new("s1", "crashed-turn");
    let mut reserved = initial_gate
        .reserve(
            &scope,
            &crashed_turn,
            &peer,
            &Default::default(),
            crate::turns::session_gate::RunAdmission::NewTurn,
        )
        .unwrap();
    reserved.consuming(&crashed_turn).unwrap();
    std::mem::forget(reserved);
    drop(initial_gate);

    let restarted = SessionGate::new(gate_root);
    assert!(restarted
        .reserve_turn_ingress(
            &AgentTurnRef::new("s1", "next-turn"),
            crate::turns::session_gate::RunAdmission::NewTurn
        )
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));

    let owner = SessionOwner::new(&locks_root, SessionOwnerKind::Server);
    let observed = restarted.read(&scope).unwrap();
    restarted
        .reconcile_idle_journal(
            &scope,
            &observed,
            &talos_types::SessionHistoryCursor {
                history_generation: 0,
                completed_turn_id: Some("crashed-turn".into()),
                completed_event_sequence: 5,
            },
            &owner,
        )
        .unwrap();
    assert!(restarted
        .reserve_turn_ingress(
            &AgentTurnRef::new("s1", "next-turn"),
            crate::turns::session_gate::RunAdmission::NewTurn
        )
        .is_ok());

    harness.service.drain_execution_delivery().await;
}
