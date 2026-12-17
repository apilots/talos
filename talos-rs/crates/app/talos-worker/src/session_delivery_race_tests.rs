use super::*;

#[tokio::test]
async fn busy_session_cancellation_then_success_and_clear_revocation_policies_work_end_to_end() {
    let llm = MockLlmServer::start().await;
    let home = tempfile::tempdir().unwrap();
    let config = write_worker_config_file(&worker_config(home.path(), &llm.endpoint));
    let worker = TalosWorker::build(config, worker_resources())
        .await
        .unwrap();
    worker.use_local_resources(|_| Box::pin(async { Ok(worker_resources()) }));
    let target =
        seed_primary_session(&worker, "target-flow", "default", "alice", "seed", true).await;
    let store = worker.execution_store();

    // 1. Busy Session defers admission without duplicate Provider calls, then admits once idle.
    let d_busy = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "cli-busy".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "wait for idle".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    llm.hold_next.store(true, Ordering::SeqCst);
    let active_settlement = run_ordinary_harness_turn(&worker, &target, "busy-turn", "hello").await;
    llm.held_reached.notified().await;

    let deferred = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_busy.delivery_id.clone(),
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert_eq!(
        deferred.receipt.status,
        WorkerDeliveryReceiptStatus::Pending
    );
    assert!(deferred.completion.is_none());
    assert_eq!(llm.call_count(), 1);

    llm.release.notify_one();
    assert!(matches!(
        active_settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));

    let admitted_after_busy = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_busy.delivery_id.clone(),
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(matches!(
        admitted_after_busy.receipt.status,
        WorkerDeliveryReceiptStatus::Admitted { .. }
    ));
    assert!(matches!(
        admitted_after_busy
            .completion
            .unwrap()
            .recv()
            .await
            .unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(llm.call_count(), 2);

    // 2. Cancellation after boundary followed by later success still rejects d_cancel,
    // while fresh authorization after that cancellation succeeds.
    let d_cancel = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "cli-cancel".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "must reject on cancel".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    llm.hold_next.store(true, Ordering::SeqCst);
    let cancel_settlement =
        run_ordinary_harness_turn(&worker, &target, "turn-to-cancel", "cancel me").await;
    llm.held_reached.notified().await;
    let (host, auth) = worker
        .ensure_local_execution(Some(SessionOwnerKind::Server))
        .await
        .unwrap();
    let harness = worker
        .local_harness(&host, "default", &auth, host.local_coordinator_id())
        .unwrap();
    harness
        .interrupt(agent_protocol::AgentInterruptParams {
            agent_id: "default".into(),
            identity: AgentTurnRef::new(&target.session_id, "turn-to-cancel"),
        })
        .await
        .unwrap();
    llm.release.notify_one();
    let _ = cancel_settlement.recv().await.unwrap();

    // Later Turn succeeds on target.
    let ok_settlement =
        run_ordinary_harness_turn(&worker, &target, "turn-later-ok", "succeed").await;
    assert!(matches!(
        ok_settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    let calls_before_cancel_check = llm.call_count();

    let rejected_cancel = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_cancel.delivery_id.clone(),
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(matches!(
        rejected_cancel.receipt.status,
        WorkerDeliveryReceiptStatus::Rejected { .. }
    ));
    assert_eq!(llm.call_count(), calls_before_cancel_check);

    // Fresh authorization after cancellation admits normally.
    let d_fresh = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "cli-fresh-after-cancel".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "fresh after cancel".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let fresh_outcome = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_fresh.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(matches!(
        fresh_outcome.receipt.status,
        WorkerDeliveryReceiptStatus::Admitted { .. }
    ));
    assert!(matches!(
        fresh_outcome.completion.unwrap().recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(llm.call_count(), calls_before_cancel_check + 1);

    // 3. Clear & retire reject pending unadmitted deliveries, while already admitted receipts survive clear.
    let d_cleared = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "cli-cleared".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "cleared before admit".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let state = harness
        .read_session_execution_state(target.clone())
        .await
        .unwrap()
        .unwrap();
    harness
        .clear_session(target.clone(), state.history_cursor)
        .await
        .unwrap();
    let rejected_clear = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_cleared.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(matches!(
        rejected_clear.receipt.status,
        WorkerDeliveryReceiptStatus::Rejected { .. }
    ));
    // Already-admitted d_busy still replays Admitted after clear!
    let d_busy_after_clear = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_busy.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(matches!(
        d_busy_after_clear.receipt.status,
        WorkerDeliveryReceiptStatus::Admitted { .. }
    ));
    assert_eq!(llm.call_count(), calls_before_cancel_check + 1);

    worker.shutdown().await.unwrap();
    llm.shutdown().await;
}

#[tokio::test]
async fn two_processes_competing_over_one_isolated_home_admit_once_with_single_provider_call() {
    const ENV_HOME: &str = "TALOS_TEST_DELIVERY_PEER_HOME";
    const ENV_ENDPOINT: &str = "TALOS_TEST_DELIVERY_PEER_LLM";
    const ENV_DELIVERY_ID: &str = "TALOS_TEST_DELIVERY_PEER_ID";
    const ENV_READY_FILE: &str = "TALOS_TEST_DELIVERY_PEER_READY";
    const ENV_GO_FILE: &str = "TALOS_TEST_DELIVERY_PEER_GO";

    if let (Some(home), Some(endpoint), Some(delivery_id), Some(ready), Some(go)) = (
        std::env::var_os(ENV_HOME).map(PathBuf::from),
        std::env::var(ENV_ENDPOINT).ok(),
        std::env::var(ENV_DELIVERY_ID).ok(),
        std::env::var_os(ENV_READY_FILE).map(PathBuf::from),
        std::env::var_os(ENV_GO_FILE).map(PathBuf::from),
    ) {
        let config = worker_config(&home, &endpoint);
        let worker = TalosWorker::build_personal(
            config,
            worker_resources(),
            talos_types::BrowserHostKind::Native,
        )
        .await
        .unwrap();
        std::fs::write(&ready, b"ready").unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !go.exists() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for parent go signal"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let outcome = worker
            .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
                delivery_id,
                user_id: "alice".into(),
                session_owner_kind: Some(SessionOwnerKind::Cli),
            })
            .await
            .unwrap();
        if let Some(completion) = outcome.completion {
            assert!(matches!(
                completion.recv().await.unwrap(),
                AgentRunSettlement::Finished { result: Ok(()), .. }
            ));
        }
        worker.shutdown().await.unwrap();
        return;
    }

    let llm = MockLlmServer::start().await;
    let home = tempfile::tempdir().unwrap();
    let config = write_worker_config_file(&worker_config(home.path(), &llm.endpoint));
    let worker = TalosWorker::build_personal(
        config,
        worker_resources(),
        talos_types::BrowserHostKind::Native,
    )
    .await
    .unwrap();
    let target =
        seed_primary_session(&worker, "target-race", "default", "alice", "seed", true).await;
    let store = worker.execution_store();
    let d1 = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "cli-race-2proc".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "two processes one admission".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    let signal_dir = tempfile::tempdir().unwrap();
    let ready_file = signal_dir.path().join("ready");
    let go_file = signal_dir.path().join("go");

    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("session_delivery::tests::race_tests::two_processes_competing_over_one_isolated_home_admit_once_with_single_provider_call")
        .arg("--nocapture")
        .env(ENV_HOME, home.path())
        .env(ENV_ENDPOINT, &llm.endpoint)
        .env(ENV_DELIVERY_ID, &d1.delivery_id)
        .env(ENV_READY_FILE, &ready_file)
        .env(ENV_GO_FILE, &go_file)
        .spawn()
        .unwrap();

    let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !ready_file.exists() {
        assert!(
            tokio::time::Instant::now() < wait_deadline,
            "child worker did not become ready"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // Release child and race parent simultaneously over the same TALOS_HOME.
    std::fs::write(&go_file, b"go").unwrap();
    let parent_outcome = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d1.delivery_id.clone(),
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    if let Some(completion) = parent_outcome.completion {
        assert!(matches!(
            completion.recv().await.unwrap(),
            AgentRunSettlement::Finished { result: Ok(()), .. }
        ));
    }

    let child_status = child.wait().await.unwrap();
    assert!(child_status.success(), "peer worker failed: {child_status}");

    // Assert the first two racing processes achieved durable admission with exactly 1 Provider call BEFORE any replay.
    let receipt = store
        .delivery_receipt(&d1.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap();
    let WorkerDeliveryReceiptStatus::Admitted { turn } = receipt.status.clone() else {
        panic!(
            "expected Admitted receipt after two-process race before replay, got {:?}",
            receipt.status
        );
    };
    assert_eq!(llm.call_count(), 1);
    let pool = execution_sqlite_pool(&worker).await;
    let admissions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM turn_admissions WHERE session_id = ? AND json_extract(request_json, '$.params.delivery_input') = ?",
    )
    .bind(&target.session_id)
    .bind(&d1.delivery_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    pool.close().await;
    assert_eq!(admissions, 1);
    assert_eq!(
        store.turn_delivery_input(&turn).await.unwrap().as_deref(),
        Some(d1.delivery_id.as_str())
    );

    // Replay after the race must return the exact same receipt with zero execution or Provider calls.
    let replayed = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d1.delivery_id.clone(),
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(replayed.completion.is_none());
    assert_eq!(replayed.receipt, receipt);
    assert_eq!(llm.call_count(), 1);

    worker.shutdown().await.unwrap();
    llm.shutdown().await;
}

#[tokio::test]
async fn policy_denials_forward_revalidation_and_unconfirmed_session_gate_behave_safely() {
    use agent_protocol::WorkerEnvironmentContext;

    let llm = MockLlmServer::start().await;
    let home = tempfile::tempdir().unwrap();
    let config = write_worker_config_file(&worker_config(home.path(), &llm.endpoint));
    let worker = TalosWorker::build(config, worker_resources())
        .await
        .unwrap();
    worker.set_delivery_scan_scope(agent_protocol::SessionScanScope::Disabled);
    let store = worker.execution_store();

    // 1. Valid forward delivery preserves original message_id & author; cleared forward source rejects.
    let source = seed_primary_session(&worker, "fwd-src", "default", "alice", "t-src", false).await;
    finish_seeded_turn(
        &store,
        &source,
        "t-src",
        2,
        vec![AgentMessage {
            message_id: "orig-agent-msg".into(),
            turn_id: "t-src".into(),
            role: AgentMessageRole::Agent,
            status: AgentMessageStatus::Completed,
            blocks: vec![AgentMessageBlock {
                block_id: "b-1".into(),
                status: AgentMessageBlockStatus::Completed,
                content: AgentMessageBlockContent::AssistantText(AgentAssistantText {
                    phase: AgentAssistantTextPhase::FinalAnswer,
                    text: "forwarded insight".into(),
                }),
                started_at: 2,
                completed_at: Some(2),
            }],
            created_at: 2,
            completed_at: Some(2),
        }],
    )
    .await;
    let target = seed_primary_session(&worker, "fwd-tgt", "default", "alice", "t-tgt", true).await;

    let d_fwd_ok = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "fwd-ok".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Forward {
                    source_turn: AgentTurnRef::new("fwd-src", "t-src"),
                    message_id: "orig-agent-msg".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let d_fwd_cleared = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "fwd-cleared".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Forward {
                    source_turn: AgentTurnRef::new("fwd-src", "t-src"),
                    message_id: "orig-agent-msg".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    let fwd_outcome = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_fwd_ok.delivery_id.clone(),
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(matches!(
        fwd_outcome.receipt.status,
        WorkerDeliveryReceiptStatus::Admitted { .. }
    ));
    assert_eq!(fwd_outcome.receipt.message_id, "orig-agent-msg");
    assert!(matches!(
        fwd_outcome.completion.unwrap().recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(llm.call_count(), 1);

    // Clear source Session -> pending forward is definitively rejected.
    let (host, auth) = worker
        .ensure_local_execution(Some(SessionOwnerKind::Server))
        .await
        .unwrap();
    let src_harness = worker
        .local_harness(&host, "default", &auth, host.local_coordinator_id())
        .unwrap();
    let src_state = src_harness
        .read_session_execution_state(source.clone())
        .await
        .unwrap()
        .unwrap();
    src_harness
        .clear_session(source, src_state.history_cursor)
        .await
        .unwrap();
    let fwd_rejected = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_fwd_cleared.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(matches!(
        fwd_rejected.receipt.status,
        WorkerDeliveryReceiptStatus::Rejected { .. }
    ));
    assert_eq!(llm.call_count(), 1);

    // 2. Personal Agent disabled rejects pending delivery safely.
    let env_ctx = WorkerEnvironmentContext {
        user_id: "alice".into(),
        username: None,
        workspace_id: None,
    };
    let personal = worker
        .agent_definitions()
        .create(
            env_ctx.clone(),
            agent_protocol::AgentDefinitionCreateParams {
                agent_id: "personal-1".into(),
                name: "Personal".into(),
                enabled: true,
                description: "Helper".into(),
                provider_kind: talos_types::AgentProviderKind::Kernel,
            },
        )
        .await
        .unwrap();
    let personal_sid = personal.conversation_session_id.clone().unwrap();
    let _personal_ctx = seed_primary_session(
        &worker,
        &personal_sid,
        "personal-1",
        "alice",
        "p-seed",
        true,
    )
    .await;
    let d_personal = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "pers-dis".into(),
                },
                target_session_id: personal_sid.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "disabled agent".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    worker
        .agent_definitions()
        .update(
            env_ctx,
            agent_protocol::AgentDefinitionUpdateParams {
                agent_id: "personal-1".into(),
                expected_definition_revision: personal.definition_revision,
                name: "Personal".into(),
                enabled: false,
                description: "Helper".into(),
            },
        )
        .await
        .unwrap();
    let disabled_outcome = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_personal.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(matches!(
        disabled_outcome.receipt.status,
        WorkerDeliveryReceiptStatus::Rejected { .. }
    ));
    assert_eq!(llm.call_count(), 1);

    // 3. Unconfirmed SessionGate cleanup marker keeps delivery Pending without resubmission.
    let gate_dir = worker
        .config()
        .read()
        .unwrap()
        .talos_paths()
        .data_dir
        .join("worker/execution-admission");
    let unconfirmed_target =
        seed_primary_session(&worker, "gate-unc", "default", "alice", "g-seed", true).await;
    let d_unc = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "gate-unc-1".into(),
                },
                target_session_id: unconfirmed_target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "wait cleanup".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let digest = <sha2::Sha256 as sha2::Digest>::digest(unconfirmed_target.session_id.as_bytes());
    let marker_path = gate_dir.join(format!("{digest:x}.json"));
    std::fs::create_dir_all(&gate_dir).unwrap();
    std::fs::write(
        &marker_path,
        serde_json::to_vec(&serde_json::json!({
            "binding": {
                "agent_id": "default",
                "workspace_id": "workspace-1",
                "user_id": "alice"
            },
            "head": {
                "historyGeneration": 0,
                "completedTurnId": "g-seed",
                "completedEventSequence": 3
            },
            "coordinator_id": uuid::Uuid::new_v4().to_string(),
            "active": {
                "sessionId": unconfirmed_target.session_id,
                "turnId": "crashed-unconfirmed-turn"
            },
            "cleanup_confirmed": false
        }))
        .unwrap(),
    )
    .unwrap();
    let unc_outcome = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_unc.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert_eq!(
        unc_outcome.receipt.status,
        WorkerDeliveryReceiptStatus::Pending
    );
    assert_eq!(llm.call_count(), 1);

    worker.shutdown().await.unwrap();
    llm.shutdown().await;
}

#[tokio::test]
async fn concurrent_same_worker_admit_serializes_single_provider_call_valid_settlement_and_usable_gate(
) {
    let llm = MockLlmServer::start().await;
    let home = tempfile::tempdir().unwrap();
    let config = write_worker_config_file(&worker_config(home.path(), &llm.endpoint));
    let worker = TalosWorker::build(config, worker_resources())
        .await
        .unwrap();
    worker.use_local_resources(|_| Box::pin(async { Ok(worker_resources()) }));
    let target = seed_primary_session(
        &worker,
        "target-same-worker-race",
        "default",
        "alice",
        "seed",
        true,
    )
    .await;
    let store = worker.execution_store();

    let d1 = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "same-worker-race-1".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "concurrent same worker delivery".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    llm.hold_next.store(true, Ordering::SeqCst);
    let barrier = Arc::new(tokio::sync::Barrier::new(4));
    let mut handles = Vec::with_capacity(4);
    for _ in 0..4 {
        let worker = worker.clone();
        let delivery_id = d1.delivery_id.clone();
        let barrier = barrier.clone();
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            worker
                .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
                    delivery_id,
                    user_id: "alice".into(),
                    session_owner_kind: Some(SessionOwnerKind::Server),
                })
                .await
        }));
    }

    llm.held_reached.notified().await;
    llm.release.notify_one();

    let mut winner_settlement = None;
    let mut loser_count = 0usize;
    for handle in handles {
        let outcome = handle.await.unwrap().unwrap();
        assert_eq!(outcome.receipt.delivery_id, d1.delivery_id);
        if let Some(completion) = outcome.completion {
            assert!(
                winner_settlement.is_none(),
                "only one concurrent same-Worker caller may win admission"
            );
            assert!(matches!(
                outcome.receipt.status,
                WorkerDeliveryReceiptStatus::Admitted { .. }
            ));
            winner_settlement = Some(completion);
        } else {
            loser_count += 1;
            assert!(matches!(
                outcome.receipt.status,
                WorkerDeliveryReceiptStatus::Pending | WorkerDeliveryReceiptStatus::Admitted { .. }
            ));
        }
    }
    assert_eq!(loser_count, 3);
    assert!(matches!(
        winner_settlement.unwrap().recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(llm.call_count(), 1);
    assert_eq!(worker.delivery_admission.delivery_gate.in_flight_count(), 0);

    // SessionGate remains usable for subsequent Turns after the same-Worker race.
    let next_turn = run_ordinary_harness_turn(&worker, &target, "post-race-turn", "still ok").await;
    assert!(matches!(
        next_turn.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(llm.call_count(), 2);

    worker.shutdown().await.unwrap();
    llm.shutdown().await;
}

#[tokio::test]
async fn pre_start_busy_contention_restores_prepared_and_error_classification_propagates_or_rejects_safely(
) {
    let llm = MockLlmServer::start().await;
    let home = tempfile::tempdir().unwrap();
    let config = write_worker_config_file(&worker_config(home.path(), &llm.endpoint));
    let worker = TalosWorker::build(config, worker_resources())
        .await
        .unwrap();
    worker.set_delivery_scan_scope(agent_protocol::SessionScanScope::Disabled);
    worker.use_local_resources(|_| Box::pin(async { Ok(worker_resources()) }));
    let target = seed_primary_session(
        &worker,
        "target-error-class",
        "default",
        "alice",
        "seed",
        true,
    )
    .await;
    let store = worker.execution_store();

    // 1. Prepare d1, then preempt target with an ordinary Turn before `submit_prepared_delivery`.
    let d1 = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "prestart-busy-1".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "prestart contention".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    let (host, auth) = worker
        .ensure_local_execution(Some(SessionOwnerKind::Server))
        .await
        .unwrap();
    let target_info = store
        .delivery_target_info(&d1.delivery_id, "alice")
        .await
        .unwrap();
    let default_context = worker
        .resolve_delivery_policy_and_context(&target_info)
        .await;
    let WorkerDeliveryPreparationOutcome::Ready(prepared) = store
        .prepare_delivery_admission(&d1.delivery_id, "alice", true, false, default_context)
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };

    // Start an ordinary Turn so `harness.start` hits definite pre-start `ActiveTurnRunning`.
    llm.hold_next.store(true, Ordering::SeqCst);
    let busy_settlement = run_ordinary_harness_turn(&worker, &target, "preempt-turn", "busy").await;
    llm.held_reached.notified().await;

    let contended = worker
        .submit_prepared_delivery(&host, auth, &target_info, *prepared, "alice")
        .await
        .unwrap();
    assert_eq!(
        contended.receipt.status,
        WorkerDeliveryReceiptStatus::Pending
    );
    assert!(contended.completion.is_none());
    let pool = execution_sqlite_pool(&worker).await;
    let d1_state: String =
        sqlx::query_scalar("SELECT submission_state FROM session_deliveries WHERE delivery_id = ?")
            .bind(&d1.delivery_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(d1_state, "prepared");

    llm.release.notify_one();
    assert!(matches!(
        busy_settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));

    // Clearing target after the preempting Turn settles d1 cleanly as Rejected (not stuck Pending).
    let (host, auth) = worker
        .ensure_local_execution(Some(SessionOwnerKind::Server))
        .await
        .unwrap();
    let harness = worker
        .local_harness(&host, "default", &auth, host.local_coordinator_id())
        .unwrap();
    let state = harness
        .read_session_execution_state(target.clone())
        .await
        .unwrap()
        .unwrap();
    harness
        .clear_session(target.clone(), state.history_cursor)
        .await
        .unwrap();
    let rejected_after_clear = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d1.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(matches!(
        rejected_after_clear.receipt.status,
        WorkerDeliveryReceiptStatus::Rejected { .. }
    ));

    // 2. Error classification on uncertain Consuming attempts:
    //    - EventCursorExpired preserves submitting_uncertain + Pending
    //    - InternalError / Conflict propagate Err without tampering with submitting_uncertain
    //    - Proven permanent non-admission (ContextWindowExceeded) settles Rejected with safe reason.
    let d2 = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "err-class-2".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "error classification".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let target_info_2 = store
        .delivery_target_info(&d2.delivery_id, "alice")
        .await
        .unwrap();
    let ctx_2 = worker
        .resolve_delivery_policy_and_context(&target_info_2)
        .await;
    let WorkerDeliveryPreparationOutcome::Ready(_) = store
        .prepare_delivery_admission(&d2.delivery_id, "alice", true, false, ctx_2)
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };

    let unc_clear = worker
        .reconcile_submission_error(
            &host,
            &d2.delivery_id,
            "alice",
            &target,
            SubmissionStage::Consuming,
            TalosError::new(ErrorCode::EventCursorExpired, "history cleared"),
        )
        .await
        .unwrap();
    assert_eq!(
        unc_clear.receipt.status,
        WorkerDeliveryReceiptStatus::Pending
    );
    let d2_state = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT submission_state FROM session_deliveries WHERE delivery_id = ?",
        )
        .bind(&d2.delivery_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(d2_state().await, "submitting_uncertain");

    let internal_err = worker
        .reconcile_submission_error(
            &host,
            &d2.delivery_id,
            "alice",
            &target,
            SubmissionStage::Consuming,
            TalosError::internal("sqlite io failure"),
        )
        .await
        .err()
        .expect("InternalError must propagate");
    assert!(internal_err.is_code(ErrorCode::InternalError));
    assert_eq!(d2_state().await, "submitting_uncertain");

    let conflict_err = worker
        .reconcile_submission_error(
            &host,
            &d2.delivery_id,
            "alice",
            &target,
            SubmissionStage::Consuming,
            TalosError::new(ErrorCode::Conflict, "admission conflict"),
        )
        .await
        .err()
        .expect("Conflict must propagate");
    assert!(conflict_err.is_code(ErrorCode::Conflict));
    assert_eq!(d2_state().await, "submitting_uncertain");

    let permanent_reject = worker
        .reconcile_submission_error(
            &host,
            &d2.delivery_id,
            "alice",
            &target,
            SubmissionStage::Consuming,
            TalosError::new(ErrorCode::ContextWindowExceeded, "too large"),
        )
        .await
        .unwrap();
    assert!(matches!(
        permanent_reject.receipt.status,
        WorkerDeliveryReceiptStatus::Rejected { .. }
    ));

    pool.close().await;
    worker.shutdown().await.unwrap();
    llm.shutdown().await;
}
