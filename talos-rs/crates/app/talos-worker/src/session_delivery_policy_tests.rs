use super::*;
use std::sync::atomic::AtomicBool;
use talos_error::TalosError;
use talos_types::UserPermissionMode;

#[tokio::test]
async fn configured_worker_exercises_resolver_sentinel_and_unconfigured_normal_path_fails_closed() {
    let llm = MockLlmServer::start().await;

    // 1. Unconfigured Worker: normal start_local + local_harness fails closed before AND after admit_reserved_delivery.
    let home_unconf = tempfile::tempdir().unwrap();
    let cfg_unconf = write_worker_config_file(&worker_config(home_unconf.path(), &llm.endpoint));
    let unconf = TalosWorker::build(cfg_unconf, worker_resources())
        .await
        .unwrap();
    let target_unconf =
        seed_primary_session(&unconf, "target-unconf", "default", "alice", "seed", true).await;

    let normal_err = run_ordinary_harness_turn_result(&unconf, &target_unconf, "t-fail-1", "hi")
        .await
        .expect_err("unconfigured local_harness must fail closed");
    assert!(normal_err.is_code(ErrorCode::ServiceUnavailable));

    let d_unconf = unconf
        .execution_store()
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "unconf-deliv".into(),
                },
                target_session_id: target_unconf.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "scoped local delivery".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let ok_unconf = unconf
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_unconf.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(matches!(
        ok_unconf.receipt.status,
        WorkerDeliveryReceiptStatus::Admitted { .. }
    ));
    assert!(matches!(
        ok_unconf.completion.unwrap().recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(llm.call_count(), 1);

    // Even after scoped delivery succeeded, normal unconfigured path MUST STILL fail closed!
    let normal_err_after =
        run_ordinary_harness_turn_result(&unconf, &target_unconf, "t-fail-2", "hi")
            .await
            .expect_err("normal unconfigured local_harness must remain closed after delivery");
    assert!(normal_err_after.is_code(ErrorCode::ServiceUnavailable));
    assert_eq!(llm.call_count(), 1);
    unconf.shutdown().await.unwrap();

    // 2. Configured Worker: authorized local delivery makes ZERO product resolver callbacks
    // while regular invocations still consult the resolver and fail closed on denial.
    let home_conf = tempfile::tempdir().unwrap();
    let cfg_conf = write_worker_config_file(&worker_config(home_conf.path(), &llm.endpoint));
    let conf = TalosWorker::build(cfg_conf, worker_resources())
        .await
        .unwrap();
    let target_conf =
        seed_primary_session(&conf, "target-conf", "default", "alice", "seed", true).await;

    let sentinel_calls = Arc::new(AtomicUsize::new(0));
    let deny_next = Arc::new(AtomicBool::new(false));
    let seen_session_id = Arc::new(std::sync::Mutex::new(None));
    conf.use_local_resources({
        let sentinel_calls = sentinel_calls.clone();
        let deny_next = deny_next.clone();
        let seen_session_id = seen_session_id.clone();
        move |session| {
            let sentinel_calls = sentinel_calls.clone();
            let deny_next = deny_next.clone();
            let seen_session_id = seen_session_id.clone();
            Box::pin(async move {
                sentinel_calls.fetch_add(1, Ordering::SeqCst);
                *seen_session_id.lock().unwrap() = Some(session.session_id.clone());
                if deny_next.load(Ordering::SeqCst) {
                    return Err(TalosError::authorization_denied());
                }
                Ok(worker_resources())
            })
        }
    });

    // Simulate a configured custom/registered Worker host (`node_id != "embedded"`).
    conf.execution_host("node-configured-1", SessionOwnerKind::Server, true, || {
        crate::ingress::WorkerExecution::new("node-configured-1".into(), conf.config(), vec![])
            .with_session_policy(SessionOwnerKind::Server)
    })
    .unwrap();

    // Even if the configured product resolver would deny, authorized local delivery uses
    // Worker-local scope authorization and restricted local resources with 0 resolver calls.
    deny_next.store(true, Ordering::SeqCst);
    let d_conf = conf
        .execution_store()
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "conf-deliv-1".into(),
                },
                target_session_id: target_conf.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "configured worker".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let ok_conf = conf
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_conf.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: None,
        })
        .await
        .unwrap();
    assert!(matches!(
        ok_conf.receipt.status,
        WorkerDeliveryReceiptStatus::Admitted { .. }
    ));
    assert!(matches!(
        ok_conf.completion.unwrap().recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(sentinel_calls.load(Ordering::SeqCst), 0);
    assert!(seen_session_id.lock().unwrap().is_none());
    assert_eq!(llm.call_count(), 2);

    // Unauthorized local delivery (wrong actor) executes 0 Provider calls and 0 resolver calls.
    let d_unauth = conf
        .execution_store()
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "conf-deliv-unauth".into(),
                },
                target_session_id: target_conf.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "unauthorized actor".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let unauth_err = conf
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_unauth.delivery_id,
            user_id: "bob".into(),
            session_owner_kind: None,
        })
        .await
        .err()
        .expect("foreign user must be denied before Provider execution");
    assert!(unauth_err.is_code(ErrorCode::PermissionDenied));
    assert_eq!(sentinel_calls.load(Ordering::SeqCst), 0);
    assert_eq!(llm.call_count(), 2);

    // Regular invocation on the configured Worker still consults the resolver and fails closed on denial.
    let denied_regular =
        run_ordinary_harness_turn_result(&conf, &target_conf, "t-reg-deny", "hello")
            .await
            .expect_err("regular invocation must fail closed when configured resolver denies");
    assert!(denied_regular.is_code(ErrorCode::PermissionDenied));
    assert_eq!(sentinel_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        seen_session_id.lock().unwrap().as_deref(),
        Some("target-conf")
    );
    assert_eq!(llm.call_count(), 2);

    // Once the configured resolver allows, regular invocation consults it and executes once.
    deny_next.store(false, Ordering::SeqCst);
    let ok_regular = run_ordinary_harness_turn_result(&conf, &target_conf, "t-reg-ok", "hello")
        .await
        .unwrap();
    assert!(matches!(
        ok_regular.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(sentinel_calls.load(Ordering::SeqCst), 2);
    assert_eq!(llm.call_count(), 3);

    conf.shutdown().await.unwrap();
    llm.shutdown().await;
}

#[tokio::test]
async fn changed_permission_mode_and_transient_errors_preserve_safety_and_pending_state() {
    let llm = MockLlmServer::start().await;
    let home = tempfile::tempdir().unwrap();
    let config = write_worker_config_file(&worker_config(home.path(), &llm.endpoint));
    let worker = TalosWorker::build(config.clone(), worker_resources())
        .await
        .unwrap();
    worker.set_delivery_scan_scope(agent_protocol::SessionScanScope::Disabled);
    let target =
        seed_primary_session(&worker, "target-policy", "default", "alice", "seed", true).await;
    let store = worker.execution_store();

    // 1. Transient config/model error (missing model) preserves Pending and admits once config is restored.
    let d_transient = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "transient-cfg".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "survive transient config error".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // Remove turn_admissions seed temporarily? Instead test empty model catalog on a fresh target session
    // with no prior turn_admissions, so resolve_default_model_selection fails with ProviderUnavailable.
    let fresh_target = seed_primary_session(
        &worker,
        "target-fresh-cfg",
        "default",
        "alice",
        "seed2",
        true,
    )
    .await;
    let pool = execution_sqlite_pool(&worker).await;
    sqlx::query("DELETE FROM turn_admissions WHERE session_id = ?")
        .bind(&fresh_target.session_id)
        .execute(&pool)
        .await
        .unwrap();
    let d_fresh_cfg = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "fresh-cfg".into(),
                },
                target_session_id: fresh_target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "pending during missing model".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let saved_llm = worker.config().read().unwrap().llm.clone();
    worker.config().write().unwrap().llm = Default::default();
    let err = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_fresh_cfg.delivery_id.clone(),
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .err()
        .expect("missing model config must return transient error");
    assert!(err.is_code(ErrorCode::ProviderUnavailable));
    assert_eq!(
        store
            .delivery_receipt(&d_fresh_cfg.delivery_id, "alice")
            .await
            .unwrap()
            .unwrap()
            .status,
        WorkerDeliveryReceiptStatus::Pending
    );

    // Restore config -> admits cleanly!
    worker.config().write().unwrap().llm = saved_llm;
    let ok_cfg = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_fresh_cfg.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(matches!(
        ok_cfg.receipt.status,
        WorkerDeliveryReceiptStatus::Admitted { .. }
    ));
    assert!(matches!(
        ok_cfg.completion.unwrap().recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(llm.call_count(), 1);

    // 2. Changed permission_mode on target session after initial preparation rejects on retry!
    // Prepare d_transient once (capturing permission_mode: None), then settle as busy/prepared.
    let _ = store
        .prepare_delivery_admission(
            &d_transient.delivery_id,
            "alice",
            true,
            false,
            Ok(talos_agent_store::WorkerDeliveryPreparedContext {
                history_cursor: Some(talos_types::SessionHistoryCursor {
                    history_generation: 0,
                    completed_turn_id: None,
                    completed_event_sequence: 0,
                }),
                project_id: Some("proj-1".into()),
                working_directory: None,
                environment: None,
                model: Some(
                    talos_types::resolve_default_model_selection(&config.llm)
                        .unwrap()
                        .resolve_in_catalog(talos_types::resolve_model_catalog(&config.llm))
                        .unwrap(),
                ),
                model_selection: talos_types::resolve_default_model_selection(&config.llm).unwrap(),
                permission_mode: None,
            }),
        )
        .await
        .unwrap();
    store
        .settle_delivery_submission_outcome(
            &d_transient.delivery_id,
            "alice",
            talos_agent_store::WorkerDeliverySubmissionOutcome::RestorePrepared,
        )
        .await
        .unwrap();

    // Update target session's latest run context permission_mode to ApproveForMe before retry.
    let changed_mode = serde_json::to_value(UserPermissionMode::ApproveForMe).unwrap();
    sqlx::query(
        "UPDATE turn_admissions
         SET request_json = json_set(request_json, '$.params.context.permission_mode', ?)
         WHERE session_id = ?",
    )
    .bind(changed_mode.as_str().unwrap())
    .bind(&target.session_id)
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let changed_perm = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_transient.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(matches!(
        changed_perm.receipt.status,
        WorkerDeliveryReceiptStatus::Rejected { .. }
    ));
    assert_eq!(llm.call_count(), 1);

    worker.shutdown().await.unwrap();
    llm.shutdown().await;
}

#[tokio::test]
async fn permission_change_between_preparation_and_exclusive_binding_rejects_without_provider_or_stuck_gate(
) {
    let llm = MockLlmServer::start().await;
    let home = tempfile::tempdir().unwrap();
    let cfg = write_worker_config_file(&worker_config(home.path(), &llm.endpoint));
    let worker = TalosWorker::build(cfg, worker_resources()).await.unwrap();
    // This test controls preparation and submission across an interleaved Turn.
    worker.set_delivery_scan_scope(agent_protocol::SessionScanScope::Disabled);
    worker.use_local_resources(|_| Box::pin(async { Ok(worker_resources()) }));
    let target = seed_primary_session(
        &worker,
        "target-race-perm",
        "default",
        "alice",
        "seed",
        true,
    )
    .await;
    let store = worker.execution_store();

    let delivery = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "race-perm-change".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "must reject after permission tightens".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // Phase 1: pin the Session (reentrant on the same Worker) and prepare the delivery
    // while target has `permission_mode: None`.
    let (host, auth) = worker
        .ensure_local_execution(Some(SessionOwnerKind::Server))
        .await
        .unwrap();
    let target_info = store
        .delivery_target_info(&delivery.delivery_id, "alice")
        .await
        .unwrap();
    let _ownership = host
        .execution
        .session_owner()
        .pin(&target_info.target_session_id)
        .unwrap();
    let default_context = worker
        .resolve_delivery_policy_and_context(&target_info)
        .await;
    let prepared = match store
        .prepare_delivery_admission(&delivery.delivery_id, "alice", true, false, default_context)
        .await
        .unwrap()
    {
        talos_agent_store::WorkerDeliveryPreparationOutcome::Ready(prepared) => *prepared,
        other => panic!("expected Ready prepared delivery, got {other:?}"),
    };
    assert_eq!(prepared.context.permission_mode, None);

    // Interleave: while the same Worker still holds the reentrant pin, an ordinary Turn
    // runs and completes on the target Session with a stricter permission mode.
    let ordinary_settlement = run_ordinary_harness_turn_with_permission(
        &worker,
        &target,
        "interleaved-stricter-turn",
        "tighten permissions",
        Some(UserPermissionMode::ApproveForMe),
    )
    .await
    .unwrap();
    assert!(matches!(
        ordinary_settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(llm.call_count(), 1);

    // Phase 2: submit the already-prepared delivery; exclusive SessionGate + binder recheck
    // must detect the permission change BEFORE irreversible admission and Provider invocation.
    let outcome = worker
        .submit_prepared_delivery(&host, auth, &target_info, prepared, "alice")
        .await
        .unwrap();
    assert!(matches!(
        outcome.receipt.status,
        WorkerDeliveryReceiptStatus::Rejected { .. }
    ));
    assert!(outcome.completion.is_none());
    // Zero Provider calls for the rejected delivery (still only the 1 ordinary Turn).
    assert_eq!(llm.call_count(), 1);

    // Zero delivery admissions in the execution store.
    let pool = execution_sqlite_pool(&worker).await;
    let delivery_admissions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM turn_admissions
         WHERE session_id = ?
           AND json_extract(request_json, '$.params.delivery_input') = ?",
    )
    .bind(&target.session_id)
    .bind(&delivery.delivery_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(delivery_admissions, 0);
    pool.close().await;

    // SessionGate must NOT be stuck: target is idle and handoff_ready, and a subsequent
    // ordinary Turn admits and finishes cleanly.
    let state = host
        .execution
        .durable_state_if_available(&target)
        .await
        .unwrap();
    assert!(state.active_turn.is_none());
    assert!(state.handoff_ready);

    let follow_up_settlement = run_ordinary_harness_turn_with_permission(
        &worker,
        &target,
        "after-rejected-delivery",
        "still works",
        Some(UserPermissionMode::ApproveForMe),
    )
    .await
    .unwrap();
    assert!(matches!(
        follow_up_settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(llm.call_count(), 2);

    drop(_ownership);
    worker.shutdown().await.unwrap();
    llm.shutdown().await;
}

#[tokio::test]
async fn cleared_and_retired_deliveries_reject_deterministically_without_default_llm_config() {
    let llm = MockLlmServer::start().await;
    let home = tempfile::tempdir().unwrap();
    let cfg = write_worker_config_file(&worker_config(home.path(), &llm.endpoint));
    let worker = TalosWorker::build(cfg, worker_resources()).await.unwrap();
    worker.set_delivery_scan_scope(agent_protocol::SessionScanScope::Disabled);
    let target_clear = seed_primary_session(
        &worker,
        "target-no-llm-clear",
        "default",
        "alice",
        "seed-1",
        true,
    )
    .await;
    let target_retire = seed_primary_session(
        &worker,
        "target-no-llm-retire",
        "default",
        "alice",
        "seed-2",
        true,
    )
    .await;
    let store = worker.execution_store();

    let d_clear = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "no-llm-clear".into(),
                },
                target_session_id: target_clear.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "cleared without llm".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let d_retire = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "no-llm-retire".into(),
                },
                target_session_id: target_retire.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "retired without llm".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // Clear target_clear (gen 0 -> 1) and retire target_retire, then clear default LLM config.
    store.clear(&target_clear, 0).await.unwrap();
    store.retire(&target_retire).await.unwrap();
    worker.config().write().unwrap().llm = Default::default();

    let cleared = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_clear.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(matches!(
        cleared.receipt.status,
        WorkerDeliveryReceiptStatus::Rejected { .. }
    ));

    let retired = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_retire.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(matches!(
        retired.receipt.status,
        WorkerDeliveryReceiptStatus::Rejected { .. }
    ));
    assert_eq!(llm.call_count(), 0);

    worker.shutdown().await.unwrap();
    llm.shutdown().await;
}

#[tokio::test]
async fn pre_start_clear_conflict_and_errors_restore_prepared_without_downgrading_uncertainty() {
    let llm = MockLlmServer::start().await;
    let home = tempfile::tempdir().unwrap();
    let config = write_worker_config_file(&worker_config(home.path(), &llm.endpoint));
    let worker = TalosWorker::build(config, worker_resources())
        .await
        .unwrap();
    worker.set_delivery_scan_scope(agent_protocol::SessionScanScope::Disabled);
    worker.use_local_resources(|_| Box::pin(async { Ok(worker_resources()) }));
    let store = worker.execution_store();
    let pool = execution_sqlite_pool(&worker).await;

    let source =
        seed_primary_session(&worker, "prestart-src", "default", "alice", "s1", false).await;
    finish_seeded_turn(
        &store,
        &source,
        "s1",
        2,
        vec![AgentMessage {
            message_id: "src-msg-1".into(),
            turn_id: "s1".into(),
            role: AgentMessageRole::Agent,
            status: AgentMessageStatus::Completed,
            blocks: vec![AgentMessageBlock {
                block_id: "b-1".into(),
                status: AgentMessageBlockStatus::Completed,
                content: AgentMessageBlockContent::AssistantText(AgentAssistantText {
                    phase: AgentAssistantTextPhase::FinalAnswer,
                    text: "source text".into(),
                }),
                started_at: 2,
                completed_at: Some(2),
            }],
            created_at: 2,
            completed_at: Some(2),
        }],
    )
    .await;
    let target =
        seed_primary_session(&worker, "prestart-tgt", "default", "alice", "t1", true).await;

    let submission_state = |delivery_id: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT submission_state FROM session_deliveries WHERE delivery_id = ?",
            )
            .bind(delivery_id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };

    // 1. Real prepare -> clear forward source -> submit_prepared_delivery hits real pre-start
    //    Conflict from `validate_delivery_admission` -> restores `prepared` while preserving
    //    Conflict -> retry settles Rejected (not stuck Pending).
    let d_fwd = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "prestart-clear-conflict".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Forward {
                    source_turn: AgentTurnRef::new("prestart-src", "s1"),
                    message_id: "src-msg-1".into(),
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
        .delivery_target_info(&d_fwd.delivery_id, "alice")
        .await
        .unwrap();
    let ctx = worker
        .resolve_delivery_policy_and_context(&target_info)
        .await;
    let WorkerDeliveryPreparationOutcome::Ready(prepared) = store
        .prepare_delivery_admission(&d_fwd.delivery_id, "alice", true, false, ctx)
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };
    assert_eq!(
        submission_state(d_fwd.delivery_id.clone()).await,
        "submitting_uncertain"
    );

    let harness = worker
        .local_harness(&host, "default", &auth, host.local_coordinator_id())
        .unwrap();
    let src_state = harness
        .read_session_execution_state(source.clone())
        .await
        .unwrap()
        .unwrap();
    harness
        .clear_session(source, src_state.history_cursor)
        .await
        .unwrap();

    let submit_err = worker
        .submit_prepared_delivery(&host, auth, &target_info, *prepared, "alice")
        .await
        .err()
        .expect("clearing forward source after prepare must fail pre-start with Conflict");
    assert!(submit_err.is_code(ErrorCode::Conflict));
    assert_eq!(
        submission_state(d_fwd.delivery_id.clone()).await,
        "prepared"
    );
    assert_eq!(llm.call_count(), 0);

    let retried = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d_fwd.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert_eq!(
        retried.receipt.status,
        WorkerDeliveryReceiptStatus::Rejected {
            reason: "Forwarded message source is no longer available.".into(),
        }
    );
    assert!(retried.completion.is_none());
    assert_eq!(llm.call_count(), 0);

    // 2. Definite pre-start auth and unclassified errors restore `prepared` while preserving the
    //    original error; idempotency mismatch, AgentAdmissionUnconfirmed and Consuming auth never
    //    downgrade `submitting_uncertain`.
    let d_err = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "prestart-err-matrix".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "prestart error matrix".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let target_info_2 = store
        .delivery_target_info(&d_err.delivery_id, "alice")
        .await
        .unwrap();
    let re_prepare = || async {
        let ctx = worker
            .resolve_delivery_policy_and_context(&target_info_2)
            .await;
        let WorkerDeliveryPreparationOutcome::Ready(_) = store
            .prepare_delivery_admission(&d_err.delivery_id, "alice", true, false, ctx)
            .await
            .unwrap()
        else {
            panic!("expected Ready");
        };
        assert_eq!(
            submission_state(d_err.delivery_id.clone()).await,
            "submitting_uncertain"
        );
    };

    for (code, message) in [
        (ErrorCode::Conflict, "target cleared prestart"),
        (ErrorCode::Unauthenticated, "expired token"),
        (ErrorCode::ResourceExpired, "expired lease"),
        (ErrorCode::InternalError, "unclassified prestart failure"),
    ] {
        re_prepare().await;
        let err = worker
            .reconcile_submission_error(
                &host,
                &d_err.delivery_id,
                "alice",
                &target,
                SubmissionStage::PreStart,
                TalosError::new(code, message),
            )
            .await
            .err()
            .expect("prestart error must propagate");
        assert!(err.is_code(code));
        assert_eq!(
            submission_state(d_err.delivery_id.clone()).await,
            "prepared"
        );
    }

    re_prepare().await;
    for (stage, code, message) in [
        (
            SubmissionStage::PreStart,
            ErrorCode::IdempotencyConflict,
            "command mismatch",
        ),
        (
            SubmissionStage::Consuming,
            ErrorCode::Unauthenticated,
            "consuming auth failed",
        ),
    ] {
        let err = worker
            .reconcile_submission_error(
                &host,
                &d_err.delivery_id,
                "alice",
                &target,
                stage,
                TalosError::new(code, message),
            )
            .await
            .err()
            .expect("error must propagate");
        assert!(err.is_code(code));
        assert_eq!(
            submission_state(d_err.delivery_id.clone()).await,
            "submitting_uncertain"
        );
    }

    let unconfirmed = worker
        .reconcile_submission_error(
            &host,
            &d_err.delivery_id,
            "alice",
            &target,
            SubmissionStage::PreStart,
            agent_protocol::AgentAdmissionUnconfirmed::wrap(TalosError::internal("lost ack")),
        )
        .await
        .unwrap();
    assert_eq!(
        unconfirmed.receipt.status,
        WorkerDeliveryReceiptStatus::Pending
    );
    assert_eq!(
        submission_state(d_err.delivery_id.clone()).await,
        "submitting_uncertain"
    );

    pool.close().await;
    worker.shutdown().await.unwrap();
    llm.shutdown().await;
}

async fn run_ordinary_harness_turn_result(
    worker: &TalosWorker,
    scope: &AgentSessionContext,
    turn_id: &str,
    text: &str,
) -> talos_error::TalosResult<AgentRunSettlementReceiver> {
    run_ordinary_harness_turn_with_permission(worker, scope, turn_id, text, None).await
}

async fn run_ordinary_harness_turn_with_permission(
    worker: &TalosWorker,
    scope: &AgentSessionContext,
    turn_id: &str,
    text: &str,
    permission_mode: Option<UserPermissionMode>,
) -> talos_error::TalosResult<AgentRunSettlementReceiver> {
    let (host, auth) = worker
        .ensure_local_execution(Some(SessionOwnerKind::Server))
        .await?;
    let harness =
        worker.local_harness(&host, &scope.agent_id, &auth, host.local_coordinator_id())?;
    let config = worker.config().read().unwrap().clone();
    let model_selection = talos_types::resolve_default_model_selection(&config.llm)?;
    let execution = harness
        .start(AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            delivery_input: None,
            context: AgentContext {
                tree_identity: SessionTreeIdentity::Primary,
                history_cursor: None,
                session: scope.clone(),
                turn_id: turn_id.into(),
                project_id: Some("proj-1".into()),
                working_directory: None,
                environment: None,
                model: None,
                model_selection,
                permission_mode,
            },
            input: AgentMessage {
                message_id: format!("msg-{turn_id}"),
                turn_id: turn_id.into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![AgentMessageBlock {
                    block_id: format!("blk-{turn_id}"),
                    status: AgentMessageBlockStatus::Completed,
                    content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                        text: text.into(),
                    }),
                    started_at: 1,
                    completed_at: Some(1),
                }],
                created_at: 1,
                completed_at: Some(1),
            },
            intent: AgentRunIntent::Start,
        })
        .await?;
    execution.admission.permit.consume().await?;
    drop(execution.events);
    Ok(execution.settlement)
}
