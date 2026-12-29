use super::test_support::harness_fixture;
use std::sync::atomic::Ordering;
use std::time::Duration;

use talos_agent::{
    AgentHarness, AgentHarnessServices, AgentRunSettlement, AgentRunSettlementReceiver,
};
use talos_agent_api::{AgentEvent, AgentEventPayload, AgentInterruptOutcome, AgentTurnRef};

use super::test_support::{
    context, input_params, interrupt_params, run_params, session_params, FakeMode, FakeProvider,
};
use super::DefaultAgentHarness;

#[tokio::test]
async fn steering_survives_compaction_until_dispatch_and_seals_with_the_final_answer() {
    let provider = FakeProvider::new(FakeMode::Steering);
    let (_dir, harness) = harness_fixture(provider.clone()).await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let settlement = start_execution(&harness, &provider, identity.clone()).await;
    let steer = |id: &str| {
        let mut input = input_params(&identity, id);
        input.command = Some(agent_protocol::AgentCommandIdentity {
            idempotency_key: id.into(),
            request_id: id.into(),
            ..steering_command()
        });
        harness.submit_input(input)
    };
    let wait_for = |expected| {
        let provider = provider.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(5), async {
                while provider.input_received.load(Ordering::Acquire) != expected {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
    };
    for id in ["first", "second"] {
        let admission = steer(id).await.unwrap();
        assert!(matches!(
            &admission.events[..],
            [AgentEvent {
                payload: AgentEventPayload::SteeringSubmitted(_),
                ..
            }]
        ));
        admission.permit.consume().await.unwrap();
    }
    let pipeline = harness.running_invocation(&identity).unwrap().pipeline;
    assert_eq!(pipeline.checkpoint().await.messages.len(), 1);
    provider.release.notify_one();
    wait_for(true).await;
    assert!(steer("blocked")
        .await
        .err()
        .unwrap()
        .is_code(talos_error::ErrorCode::Conflict));
    let scope = session_params();
    let withdraw = |id: &str| {
        harness.inner.execution_store.withdraw_turn_input(
            &scope,
            talos_agent_api::WithdrawTurnInputRequest {
                identity: identity.clone(),
                message_id: id.to_owned(),
                client_request_id: format!("withdraw-{id}"),
            },
        )
    };
    assert_eq!(
        withdraw("first").await.unwrap().0.outcome,
        talos_agent_api::WithdrawTurnInputOutcome::Withdrawn
    );
    provider.release.notify_one();
    wait_for(false).await;
    assert!(steer("late")
        .await
        .err()
        .unwrap()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    assert_eq!(
        withdraw("second").await.unwrap().0.outcome,
        talos_agent_api::WithdrawTurnInputOutcome::AlreadyDelivered
    );
    assert_eq!(
        pipeline
            .checkpoint()
            .await
            .messages
            .iter()
            .map(|m| m.message_id.as_str())
            .collect::<Vec<_>>(),
        ["message-1", "second"]
    );
    provider.release.notify_one();
    assert!(matches!(
        settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished {
            event: AgentEvent {
                payload: AgentEventPayload::TurnCompleted(_),
                ..
            },
            ..
        }
    ));
}

#[tokio::test]
async fn input_admission_blocks_delivery_until_permit() {
    let provider = FakeProvider::new(FakeMode::Input);
    let (_journal_directory, harness) = harness_fixture(provider.clone()).await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let settlement = start_execution(&harness, &provider, identity.clone()).await;

    let input = harness
        .submit_input(input_params(&identity, "message-2"))
        .await
        .expect("admit input");
    assert!(!provider.input_received.load(Ordering::Acquire));
    assert_eq!(
        input
            .events
            .iter()
            .map(|event| event.sequence)
            .collect::<Vec<_>>(),
        vec![4, 5]
    );

    input.permit.consume().await.expect("deliver input");
    assert!(matches!(
        settlement.recv().await.expect("settle run"),
        AgentRunSettlement::Finished { .. }
    ));
    assert!(provider.input_received.load(Ordering::Acquire));
}

fn steering_command() -> agent_protocol::AgentCommandIdentity {
    agent_protocol::AgentCommandIdentity {
        command: talos_types::IdempotentCommand::TurnInput,
        idempotency_key: "steer".into(),
        request_id: "steer".into(),
        request_hash: "same-input".into(),
    }
}

#[tokio::test]
async fn losing_a_duplicate_input_admission_keeps_the_turn_running() {
    let provider = FakeProvider::new(FakeMode::Input);
    let (_directory, harness) = harness_fixture(provider.clone()).await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let settlement = start_execution(&harness, &provider, identity.clone()).await;
    let mut first = input_params(&identity, "message-2");
    first.command = Some(steering_command());
    let mut second = input_params(&identity, "message-3");
    second.command = first.command.clone();
    let invocation = harness.running_invocation(&identity).unwrap();
    let winner = harness.submit_input(first).await.unwrap();
    winner.permit.consume().await.unwrap();

    // Resume the second caller after its preflight missed the winning admission.
    let loser = harness
        .reserve_input(
            invocation,
            agent_protocol::AgentExecutionCommand::Input {
                params: Box::new(second),
            },
        )
        .await
        .unwrap();
    assert!(loser
        .permit
        .consume()
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::IdempotencyConflict));
    assert!(matches!(
        settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished {
            event: AgentEvent {
                payload: AgentEventPayload::TurnCompleted(_),
                ..
            },
            ..
        }
    ));
    assert!(provider.input_received.load(Ordering::Acquire));
}

#[tokio::test]
async fn cleared_input_key_does_not_cancel_the_next_turn() {
    let provider = FakeProvider::new(FakeMode::Input);
    let (_directory, harness) = harness_fixture(provider.clone()).await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let settlement = start_execution(&harness, &provider, identity.clone()).await;
    let mut input = input_params(&identity, "message-2");
    input.command = Some(steering_command());
    harness
        .submit_input(input)
        .await
        .unwrap()
        .permit
        .consume()
        .await
        .unwrap();
    settlement.recv().await.unwrap();

    let store = &harness.inner.execution_store;
    let scope = context(identity).session;
    store.clear(&scope, 0).await.unwrap();
    let next = AgentTurnRef::new("session-1", "turn-2");
    let mut params = run_params(next.clone(), "message-3");
    params.context.history_cursor = Some(
        store
            .execution_state(&scope)
            .await
            .unwrap()
            .unwrap()
            .history_cursor,
    );
    let provider = FakeProvider::new(FakeMode::Release);
    let harness = DefaultAgentHarness::new(
        talos_agent::ProviderInstanceKey::for_session(
            scope.provider_kind,
            scope.bound_agent_id.as_deref(),
        ),
        provider.clone(),
        store.clone(),
    );
    let run = harness.start(params).await.unwrap();
    run.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    let mut stale = input_params(&next, "message-4");
    stale.command = Some(steering_command());
    let admission = harness.submit_input(stale).await.unwrap();
    assert!(admission
        .permit
        .consume()
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::IdempotencyConflict));
    provider.release.notify_one();
    assert!(matches!(
        run.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
}

#[tokio::test]
async fn rejected_input_keeps_its_cause_after_provider_cleanup() {
    let provider = FakeProvider::new(FakeMode::RejectInput);
    let (_journal_directory, harness) = harness_fixture(provider.clone()).await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let settlement = start_execution(&harness, &provider, identity.clone()).await;

    harness
        .submit_input(input_params(&identity, "message-2"))
        .await
        .expect("admit input")
        .permit
        .consume()
        .await
        .expect("commit input admission");

    assert!(matches!(
        settlement.recv().await.expect("settle rejected input"),
        AgentRunSettlement::Finished {
            event: AgentEvent {
                payload: AgentEventPayload::TurnFailed(ref failure),
                ..
            },
            ..
        } if failure.error.code == talos_error::ErrorCode::InvalidRequest
    ));
}

#[tokio::test]
async fn interrupt_targets_one_exact_live_turn() {
    let provider = FakeProvider::new(FakeMode::Release);
    let (_journal_directory, harness) = harness_fixture(provider.clone()).await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let settlement = start_execution(&harness, &provider, identity.clone()).await;

    assert!(harness
        .interrupt(interrupt_params(AgentTurnRef::new(
            "session-1",
            "turn-wrong"
        )))
        .await
        .is_err());
    assert_eq!(
        harness
            .interrupt(interrupt_params(identity))
            .await
            .expect("interrupt exact Turn"),
        AgentInterruptOutcome::Cancelled
    );
    assert!(matches!(
        settlement.recv().await.expect("settle interrupt"),
        AgentRunSettlement::Finished {
            event: AgentEvent {
                payload: AgentEventPayload::TurnFailed(_),
                ..
            },
            ..
        }
    ));
}

#[tokio::test]
async fn waiting_settlement_returns_usage_and_releases_live_slot() {
    let provider = FakeProvider::new(FakeMode::Waiting);
    let (_journal_directory, harness) = harness_fixture(provider).await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let (_progress, settlement) = harness.begin_turn(identity.clone()).await;

    assert!(matches!(
        settlement.recv().await.expect("settle waiting"),
        AgentRunSettlement::WaitingForInput { metrics, .. } if metrics.usage.total_tokens == 3
    ));
    assert!(harness.inner.active.is_empty());
}

#[tokio::test]
async fn admitted_compaction_failure_and_cancellation_close_the_journal() {
    for cancelled in [false, true] {
        let provider = if cancelled {
            FakeProvider::new(FakeMode::Release).with_blocked_session_acquisition()
        } else {
            FakeProvider::new(FakeMode::FailAcquisition)
        };
        let (_directory, harness) = harness_fixture(provider.clone()).await;
        let identity = AgentTurnRef::new("session-1", "compact");
        let run = harness
            .compact_session(context(identity.clone()))
            .await
            .unwrap();
        run.admission.permit.consume().await.unwrap();
        let expected = if cancelled {
            provider.wait_session_requested().await;
            harness
                .interrupt(interrupt_params(identity.clone()))
                .await
                .unwrap();
            talos_error::ErrorCode::Cancelled
        } else {
            talos_error::ErrorCode::InternalError
        };
        assert!(
            matches!(run.settlement.recv().await.unwrap(), AgentRunSettlement::Finished { result: Err(error), .. } if error.is_code(expected))
        );
        let state = harness
            .inner
            .execution_store
            .execution_state(&session_params())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(state.active_turn, None);
        assert_eq!(
            state.history_cursor.completed_turn_id,
            Some(identity.turn_id)
        );
    }
}

#[tokio::test]
async fn compaction_reuses_run_execution_and_returns_usage_in_metrics() {
    let (_journal_directory, harness) = harness_fixture(FakeProvider::new(FakeMode::Release)).await;
    let gate = std::sync::Arc::new(tokio::sync::RwLock::new(()));
    let harness = harness.with_services(AgentHarnessServices {
        execution_gate: Some(gate.clone()),
        ..Default::default()
    });
    let mut execution = AgentHarness::compact_session(
        &harness,
        context(AgentTurnRef::new("session-1", "turn-compact-1")),
    )
    .await
    .expect("admit compaction");
    assert!(gate.try_write().is_err());
    execution
        .admission
        .permit
        .consume()
        .await
        .expect("start compaction");
    drop(
        gate.try_write()
            .expect("release execution gate at admission"),
    );

    assert!(matches!(
        execution
            .events
            .recv()
            .await
            .expect("compaction metrics")
            .payload,
        AgentEventPayload::MetricsUpdated(_)
    ));
    let AgentRunSettlement::Finished { metrics, .. } = execution
        .settlement
        .recv()
        .await
        .expect("settle compaction")
    else {
        panic!("compaction must finish")
    };
    assert_eq!(metrics.usage.total_tokens, 3);
}

#[tokio::test]
async fn session_maintenance_conflicts_with_a_live_turn() {
    let provider = FakeProvider::new(FakeMode::Release);
    let (_journal_directory, harness) = harness_fixture(provider.clone()).await;
    let settlement = start_execution(
        &harness,
        &provider,
        AgentTurnRef::new("session-1", "turn-1"),
    )
    .await;

    assert_eq!(
        harness
            .clear_session(session_params())
            .await
            .expect_err("clear without SessionGate must fail with InternalError")
            .error_code(),
        talos_error::ErrorCode::InternalError
    );
    provider.release.notify_waiters();
    settlement.recv().await.expect("settle run");
    harness
        .clear_session(session_params())
        .await
        .expect("clear idle Session");
    harness
        .close_session(session_params())
        .await
        .expect("close idle Session");
    assert!(provider.clear_called.load(Ordering::Acquire));
}

#[tokio::test]
async fn failed_session_maintenance_releases_its_reservation() {
    let (_journal_directory, harness) =
        harness_fixture(FakeProvider::new(FakeMode::Release).with_clear_failure()).await;

    harness
        .clear_session(session_params())
        .await
        .expect_err("fake clear must fail");

    let identity = AgentTurnRef::new("session-1", "turn-after-clear");
    let execution = harness
        .start(run_params(identity, "message-after-clear"))
        .await
        .expect("failed maintenance must release its reservation");
    drop(execution);
}

#[tokio::test]
async fn failed_session_acquisition_retains_unconfirmed_resources() {
    let (_journal_directory, harness) =
        harness_fixture(FakeProvider::new(FakeMode::UnconfirmedAcquisition)).await;
    let identity = AgentTurnRef::new("session-1", "turn-cleanup-pending");
    let (_progress, settlement) = harness.begin_turn(identity.clone()).await;
    assert_eq!(
        settlement.recv().await.unwrap_err().error_code(),
        talos_error::ErrorCode::RunCleanupUnconfirmed
    );

    assert_eq!(
        harness
            .interrupt(interrupt_params(identity))
            .await
            .expect("read cleanup state"),
        AgentInterruptOutcome::CleanupUnconfirmed { task_count: 1 }
    );
    assert!(harness
        .start(run_params(
            AgentTurnRef::new("session-1", "turn-2"),
            "message-2"
        ))
        .await
        .is_err());
    assert!(harness.close_session(session_params()).await.is_err());
}

#[tokio::test]
async fn failed_session_acquisition_releases_confirmed_resources() {
    let (_journal_directory, harness) =
        harness_fixture(FakeProvider::new(FakeMode::FailAcquisition)).await;
    let identity = AgentTurnRef::new("session-1", "turn-acquisition-failure");
    let (_progress, settlement) = harness.begin_turn(identity).await;
    assert!(matches!(
        settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { .. }
    ));
    let next = harness
        .start(run_params(
            AgentTurnRef::new("session-1", "turn-2"),
            "message-2",
        ))
        .await
        .unwrap();
    drop(next);
}

#[tokio::test]
async fn shutdown_closes_admission_before_provider_shutdown() {
    let provider = FakeProvider::new(FakeMode::Waiting);
    let (_journal_directory, harness) = harness_fixture(provider.clone()).await;
    let (_progress, settlement) = harness
        .begin_turn(AgentTurnRef::new("session-1", "turn-1"))
        .await;
    settlement.recv().await.expect("settle run");

    harness
        .stop_execution(Duration::from_secs(1))
        .await
        .unwrap();
    assert!(!provider.close_called.load(Ordering::Acquire));
    assert_eq!(provider.shutdown_count.load(Ordering::Acquire), 0);
    harness
        .shutdown(Duration::from_secs(1))
        .await
        .expect("shutdown Harness");
    assert!(provider.close_called.load(Ordering::Acquire));
    assert!(provider.shutdown_called.load(Ordering::Acquire));
    assert_eq!(provider.shutdown_count.load(Ordering::Acquire), 1);
    harness
        .stop_execution(Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(provider.shutdown_count.load(Ordering::Acquire), 1);
    assert!(harness
        .start(run_params(
            AgentTurnRef::new("session-2", "turn-2"),
            "message-2",
        ))
        .await
        .is_err());
}

#[tokio::test]
async fn shutdown_cancels_in_flight_session_acquisition() {
    let provider = FakeProvider::new(FakeMode::Release).with_blocked_session_acquisition();
    let (_journal_directory, harness) = harness_fixture(provider.clone()).await;
    let (_progress, _settlement) = harness
        .begin_turn(AgentTurnRef::new("session-1", "turn-1"))
        .await;
    provider.wait_session_requested().await;

    harness
        .shutdown(Duration::from_secs(1))
        .await
        .expect("shutdown during Session acquisition");

    assert!(provider.shutdown_called.load(Ordering::Acquire));
    assert!(harness.inner.active.is_empty());
    assert!(harness.inner.sessions.is_empty());
}

#[tokio::test]
async fn shutdown_retains_cached_session_when_close_fails() {
    let provider = FakeProvider::new(FakeMode::Waiting).with_close_failure();
    let (_journal_directory, harness) = harness_fixture(provider.clone()).await;
    let (_progress, settlement) = harness
        .begin_turn(AgentTurnRef::new("session-1", "turn-1"))
        .await;
    settlement.recv().await.expect("settle run");

    harness
        .shutdown(Duration::from_secs(1))
        .await
        .expect_err("failed Session close must fail shutdown");

    assert!(provider.close_called.load(Ordering::Acquire));
    assert!(!provider.shutdown_called.load(Ordering::Acquire));
    assert_eq!(harness.inner.sessions.len(), 1);
}

async fn start_execution(
    harness: &DefaultAgentHarness<FakeProvider>,
    provider: &FakeProvider,
    identity: AgentTurnRef,
) -> AgentRunSettlementReceiver {
    let (_progress, settlement) = harness.begin_turn(identity).await;
    provider.wait_started().await;
    settlement
}

#[tokio::test]
async fn compaction_checks_the_workspace_before_admission() {
    let (_dir, harness) = harness_fixture(FakeProvider::new(FakeMode::Release)).await;
    let harness = harness.with_services(AgentHarnessServices {
        prepare_workspace: Some(std::sync::Arc::new(|_| {
            Box::pin(async {
                Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::Conflict,
                    "Unavailable checkout",
                ))
            })
        })),
        ..Default::default()
    });
    let result =
        AgentHarness::compact_session(&harness, context(AgentTurnRef::new("session-1", "compact")))
            .await;
    assert_eq!(
        result.err().unwrap().error_code(),
        talos_error::ErrorCode::Conflict
    );
}

#[tokio::test]
async fn session_cache_isolates_owner_and_workspace_root() {
    let (_dir, harness) = harness_fixture(FakeProvider::new(FakeMode::Release)).await;
    let ctx = |user: &str, workspace: &str| agent_protocol::AgentSessionContext {
        session_kind: talos_types::SessionKind::Standard,
        provider_kind: talos_types::AgentProviderKind::Codex,
        bound_agent_id: None,
        session_id: "colliding-sid".into(),
        definition: None,
        workspace: talos_config::EffectiveWorkspace {
            workspace_id: "ws-1".into(),
            user_id: user.into(),
            root: std::path::PathBuf::from(workspace),
        },
    };
    harness
        .cache_session_for_test(ctx("alice", "/tmp/ws-a"))
        .await
        .unwrap();
    harness
        .cache_session_for_test(ctx("bob", "/tmp/ws-b"))
        .await
        .unwrap();
    harness
        .cache_session_for_test(ctx("alice", "/tmp/ws-other"))
        .await
        .unwrap();
    assert_eq!(harness.cached_session_count(), 3);
}
