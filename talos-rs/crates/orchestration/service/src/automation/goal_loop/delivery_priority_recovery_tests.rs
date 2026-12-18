//! Enqueue/withdrawal failure and cancellation safety, stale hold cleanup, and bounded
//! product-side embedded queue recovery tests.

use super::*;

#[tokio::test]
async fn embedded_enqueue_failed_publish_never_dispatches_and_leaves_no_abandoned_hold() {
    let (service, store, journal) = fixture_with_worker().await;
    let port = TestEmbeddedDeliveryPort::new(journal.clone());
    service.set_embedded_session_delivery_port(port.clone());
    service.reconcile_session_queue_owner().await.unwrap();

    // Seed Session in Worker store and reserve a delivery to observe hold/priority state.
    let (seed_id, seed_commit) = admitted(
        &service,
        &store,
        &journal,
        None,
        crate::test_support::test_user_input("seed"),
    )
    .await;
    normal_end(&service, &store, &journal, seed_id, seed_commit).await;
    let d1 = reserve_delivery(&journal, "alice", "req-fail-enqueue", "d1").await;

    // 1. Clean initial hold publish failure -> no row added, no hold on Worker, delivery Ready.
    port.fail_next_publish.store(true, Ordering::SeqCst);
    let err = service
        .add_queued_message(
            &Actor::regular("alice"),
            MessageQueueAddRequest {
                session_id: "alice".into(),
                input: crate::test_support::test_user_input("fails at hold"),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), talos_error::ErrorCode::ServiceUnavailable);
    assert!(service
        .message_queue
        .list("alice")
        .unwrap()
        .messages
        .is_empty());
    assert!(matches!(
        journal
            .prepare_delivery_admission(
                &d1.delivery_id,
                "alice",
                true,
                false,
                Ok(default_prepared_context()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Ready(_)
    ));
    journal
        .settle_delivery_submission_outcome(
            &d1.delivery_id,
            "alice",
            talos_agent_store::WorkerDeliverySubmissionOutcome::RestorePrepared,
        )
        .await
        .unwrap();

    // 2. Lost reply on initial hold publish (Worker committed `queue_held = true` then returned Err):
    //    no row is inserted, session is marked dirty, and bounded recovery releases the hold!
    port.lost_reply_next_publish.store(true, Ordering::SeqCst);
    let err = service
        .add_queued_message(
            &Actor::regular("alice"),
            MessageQueueAddRequest {
                session_id: "alice".into(),
                input: crate::test_support::test_user_input("lost reply at hold"),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), talos_error::ErrorCode::ServiceUnavailable);
    assert!(service
        .message_queue
        .list("alice")
        .unwrap()
        .messages
        .is_empty());
    // Worker committed the hold before reply was lost -> temporarily Pending until dirty retry.
    assert!(matches!(
        journal
            .prepare_delivery_admission(
                &d1.delivery_id,
                "alice",
                true,
                false,
                Ok(default_prepared_context()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Pending(_)
    ));
    assert_eq!(service.recover_embedded_session_queues().await.unwrap(), 1);
    assert!(matches!(
        journal
            .prepare_delivery_admission(
                &d1.delivery_id,
                "alice",
                true,
                false,
                Ok(default_prepared_context()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Ready(_)
    ));
    journal
        .settle_delivery_submission_outcome(
            &d1.delivery_id,
            "alice",
            talos_agent_store::WorkerDeliverySubmissionOutcome::RestorePrepared,
        )
        .await
        .unwrap();

    // 3. Confirmed hold succeeds, sync `message_queue.add` succeeds, then best-effort snapshot
    //    release publish fails transiently:
    //    confirmed hold ALREADY guarantees priority, so enqueue succeeds, delivery stays Pending,
    //    and bounded recovery + later delete cleanly release priority!
    let (busy_id, busy_commit) = admitted(
        &service,
        &store,
        &journal,
        None,
        crate::test_support::test_user_input("busy for release failure"),
    )
    .await;
    let (entered_release, release_publish) = port.arm_publish_gate(false, false);
    let svc_for_add = service.clone();
    let add_task = tokio::spawn(async move {
        svc_for_add
            .add_queued_message(
                &Actor::regular("alice"),
                MessageQueueAddRequest {
                    session_id: "alice".into(),
                    input: crate::test_support::test_user_input("succeeds under confirmed hold"),
                },
            )
            .await
    });
    let release_update = tokio::time::timeout(Duration::from_secs(2), entered_release)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(release_update.pending_user_count, 1);
    assert!(!release_update.queue_held);

    // Fail the best-effort release publish -> enqueue STILL succeeds under confirmed hold!
    release_publish.send(true).unwrap();
    let queue = add_task.await.unwrap().unwrap();
    assert_eq!(queue.messages.len(), 1);
    let queued_id = queue.messages[0].id.clone();

    normal_end(&service, &store, &journal, busy_id, busy_commit).await;
    // Confirmed hold keeps delivery Pending even before dirty retry runs.
    assert!(matches!(
        journal
            .prepare_delivery_admission(
                &d1.delivery_id,
                "alice",
                true,
                false,
                Ok(default_prepared_context()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Pending(_)
    ));

    // Deleting the queued message publishes `count = 0, queue_held = false` -> delivery Ready!
    service
        .delete_queued_message(
            &Actor::regular("alice"),
            MessageQueueDeleteRequest {
                session_id: "alice".into(),
                message_id: queued_id,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        journal
            .prepare_delivery_admission(
                &d1.delivery_id,
                "alice",
                true,
                false,
                Ok(default_prepared_context()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Ready(_)
    ));
}

#[tokio::test]
async fn embedded_enqueue_cancelled_caller_leaves_no_ghost_row_or_permanent_hold() {
    let (service, store, journal) = fixture_with_worker().await;
    let port = TestEmbeddedDeliveryPort::new(journal.clone());
    service.set_embedded_session_delivery_port(port.clone());
    service.reconcile_session_queue_owner().await.unwrap();

    // Start a busy turn so any committed User row stays in the queue for inspection.
    let (busy_id, busy_commit) = admitted(
        &service,
        &store,
        &journal,
        None,
        crate::test_support::test_user_input("busy"),
    )
    .await;
    let d1 = reserve_delivery(&journal, "alice", "req-cancel-enqueue", "d1").await;

    // 1. Cancel caller while awaiting initial hold publish AFTER Worker committed `queue_held = true`:
    //    no detached mutation runs after cancellation -> no ghost row, and dirty recovery releases hold!
    let (entered_hold, release_hold) = port.arm_publish_gate(true, true);
    let svc_clone = service.clone();
    let caller = tokio::spawn(async move {
        svc_clone
            .add_queued_message(
                &Actor::regular("alice"),
                MessageQueueAddRequest {
                    session_id: "alice".into(),
                    input: crate::test_support::test_user_input("cancelled during hold"),
                },
            )
            .await
    });
    let hold_update = tokio::time::timeout(Duration::from_secs(2), entered_hold)
        .await
        .unwrap()
        .unwrap();
    assert!(hold_update.queue_held);
    caller.abort();
    let _ = caller.await;
    let _ = release_hold.send(false);

    // No detached mutation: queue MUST remain empty!
    assert!(service
        .message_queue
        .list("alice")
        .unwrap()
        .messages
        .is_empty());
    normal_end(&service, &store, &journal, busy_id, busy_commit).await;
    // Hold was committed before cancellation -> Pending until bounded dirty recovery releases it.
    assert!(matches!(
        journal
            .prepare_delivery_admission(
                &d1.delivery_id,
                "alice",
                true,
                false,
                Ok(default_prepared_context()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Pending(_)
    ));
    assert_eq!(service.recover_embedded_session_queues().await.unwrap(), 1);
    assert!(matches!(
        journal
            .prepare_delivery_admission(
                &d1.delivery_id,
                "alice",
                true,
                false,
                Ok(default_prepared_context()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Ready(_)
    ));
    journal
        .settle_delivery_submission_outcome(
            &d1.delivery_id,
            "alice",
            talos_agent_store::WorkerDeliverySubmissionOutcome::RestorePrepared,
        )
        .await
        .unwrap();

    // 2. Cancel caller while awaiting best-effort snapshot release AFTER confirmed hold + sync add:
    //    row is committed and already protected by confirmed hold (not unmarked), and later delete
    //    or dirty recovery releases the hold cleanly!
    let (busy2_id, busy2_commit) = admitted(
        &service,
        &store,
        &journal,
        None,
        crate::test_support::test_user_input("busy 2"),
    )
    .await;
    let (entered_release, release_snapshot) = port.arm_publish_gate(false, false);
    let svc_clone = service.clone();
    let caller2 = tokio::spawn(async move {
        svc_clone
            .add_queued_message(
                &Actor::regular("alice"),
                MessageQueueAddRequest {
                    session_id: "alice".into(),
                    input: crate::test_support::test_user_input("cancelled during release"),
                },
            )
            .await
    });
    let _ = tokio::time::timeout(Duration::from_secs(2), entered_release)
        .await
        .unwrap()
        .unwrap();
    caller2.abort();
    let _ = caller2.await;
    let _ = release_snapshot.send(false);

    // Row was synchronously added under confirmed hold -> present, not busy, and protects priority.
    let queue = service.message_queue.list("alice").unwrap();
    assert_eq!(queue.messages.len(), 1);
    let queued_id = queue.messages[0].id.clone();
    assert!(!service
        .message_queue
        .is_reserved(&queued_id, "alice")
        .unwrap());
    normal_end(&service, &store, &journal, busy2_id, busy2_commit).await;
    assert!(matches!(
        journal
            .prepare_delivery_admission(
                &d1.delivery_id,
                "alice",
                true,
                false,
                Ok(default_prepared_context()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Pending(_)
    ));

    // Deleting the committed row releases priority -> delivery becomes Ready (no permanent hold!).
    service
        .delete_queued_message(
            &Actor::regular("alice"),
            MessageQueueDeleteRequest {
                session_id: "alice".into(),
                message_id: queued_id,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        journal
            .prepare_delivery_admission(
                &d1.delivery_id,
                "alice",
                true,
                false,
                Ok(default_prepared_context()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Ready(_)
    ));
}

#[tokio::test]
async fn cancelled_final_delete_and_selected_scope_switch_do_not_wedge_other_producers_and_recovery_is_bounded(
) {
    let (service, store, journal) = fixture_with_worker().await;
    let port = TestEmbeddedDeliveryPort::new(journal.clone());
    service.set_embedded_session_delivery_port(port.clone());
    service.reconcile_session_queue_owner().await.unwrap();

    // 1. Seed busy turn, enqueue 1 User message, end busy turn, and reserve a delivery.
    let (busy_id, busy_commit) = admitted(
        &service,
        &store,
        &journal,
        None,
        crate::test_support::test_user_input("busy"),
    )
    .await;
    let queue = service
        .add_queued_message(
            &Actor::regular("alice"),
            MessageQueueAddRequest {
                session_id: "alice".into(),
                input: crate::test_support::test_user_input("final user row"),
            },
        )
        .await
        .unwrap();
    let queued_id = queue.messages[0].id.clone();
    normal_end(&service, &store, &journal, busy_id, busy_commit).await;
    let d1 = reserve_delivery(&journal, "alice", "req-cancel-delete", "d1").await;

    // 2. Start a prior in-flight snapshot publish (holding `publish_lock`, already sampled count=1).
    let alice_record = store.get_session_record("alice").await.unwrap().unwrap();
    let (entered_prior, release_prior) = port.arm_publish_gate(false, false);
    let svc_prior = service.clone();
    let record_for_prior = alice_record.clone();
    let prior_task = tokio::spawn(async move {
        svc_prior
            .turns
            .publish_session_queue_priority_best_effort(&record_for_prior)
            .await;
    });
    let prior_update = tokio::time::timeout(Duration::from_secs(2), entered_prior)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(prior_update.pending_user_count, 1);

    // 3. While prior publish holds `publish_lock`, delete the last User message and CANCEL the
    //    delete future while it waits on `publish_lock`!
    let svc_del = service.clone();
    let delete_task = tokio::spawn(async move {
        svc_del
            .delete_queued_message(
                &Actor::regular("alice"),
                MessageQueueDeleteRequest {
                    session_id: "alice".into(),
                    message_id: queued_id,
                },
            )
            .await
    });
    // Wait until synchronous `message_queue.delete` has removed the row and marked dirty.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if service
                .message_queue
                .list("alice")
                .unwrap()
                .messages
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    // Cancel the delete caller while it is still blocked waiting on `publish_lock`!
    delete_task.abort();
    let _ = delete_task.await;

    // Now let the prior in-flight snapshot (count=1) finish: its older watermark MUST NOT clear
    // the newer dirty token set synchronously by the cancelled delete!
    release_prior.send(false).unwrap();
    prior_task.await.unwrap();

    // Worker still sees count=1 (delivery Pending) because delete was cancelled before publishing.
    assert!(matches!(
        journal
            .prepare_delivery_admission(
                &d1.delivery_id,
                "alice",
                true,
                false,
                Ok(default_prepared_context()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Pending(_)
    ));

    // 4. Switch `SessionScanScope::Selected` away to `"other-session"`:
    //    dirty cleanup is metadata-only and MUST still release `"alice"` so other producers
    //    (deliveries) are NOT wedged, while never dispatching unselected sessions!
    service.set_session_scan_scope(agent_protocol::SessionScanScope::Selected);
    service.turns.select_session_for_scan("other-session");
    assert_eq!(service.recover_embedded_session_queues().await.unwrap(), 1);
    assert!(matches!(
        journal
            .prepare_delivery_admission(
                &d1.delivery_id,
                "alice",
                true,
                false,
                Ok(default_prepared_context()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Ready(_)
    ));

    // 5. Bounded recovery: mark 35 dirty sessions (above batch limit 32) and verify one recovery
    //    scan processes at most 32 sessions and does NOT flush all dirty sessions per item.
    service.set_session_scan_scope(agent_protocol::SessionScanScope::All);
    for idx in 0..35 {
        let sid = format!("dirty-session-{idx:02}");
        let mut rec = alice_record.clone();
        rec.id = sid.clone();
        store.insert_session_record(&rec).await.unwrap();
        service.turns.mark_session_queue_priority_dirty(&rec);
    }
    port.publish_calls.store(0, Ordering::SeqCst);
    let progressed_first = service.recover_embedded_session_queues().await.unwrap();
    let calls_first = port.publish_calls.load(Ordering::SeqCst);
    assert_eq!(progressed_first, 32);
    assert_eq!(calls_first, 32);

    let progressed_second = service.recover_embedded_session_queues().await.unwrap();
    let calls_second = port.publish_calls.load(Ordering::SeqCst) - calls_first;
    assert_eq!(progressed_second, 3);
    assert_eq!(calls_second, 3);
}

#[tokio::test]
async fn bounded_queue_recovery_works_without_automation_respects_scope_cancellation_stopping_and_no_loop_replay(
) {
    // Intentionally do NOT call `service.install_session_automation(...)`!
    let (service, store, journal) = test_application_with_worker(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
    )
    .await;
    service
        .create_session(
            &Actor::regular("alice"),
            create_session_params("alice", request_source(), None),
        )
        .await
        .unwrap();
    let port = TestEmbeddedDeliveryPort::new(journal.clone());
    service.set_embedded_session_delivery_port(port.clone());
    service.reconcile_session_queue_owner().await.unwrap();

    // 1. Loop row without User row is NEVER replayed/dispatched by queue recovery.
    service
        .message_queue
        .add_loop(
            "alice",
            crate::test_support::test_user_input("lost loop"),
            "loop-1".into(),
            "occ-1".into(),
        )
        .unwrap();
    assert_eq!(service.recover_embedded_session_queues().await.unwrap(), 0);
    assert_eq!(
        service.message_queue.list("alice").unwrap().messages.len(),
        1
    );
    service.message_queue.clear_session("alice").unwrap();

    // 2. Seed a busy turn, queue User input, then finish the turn as Cancelled -> recovery respects cancellation!
    let (busy_id, busy_commit) = admitted(
        &service,
        &store,
        &journal,
        None,
        crate::test_support::test_user_input("busy"),
    )
    .await;
    service
        .add_queued_message(
            &Actor::regular("alice"),
            MessageQueueAddRequest {
                session_id: "alice".into(),
                input: crate::test_support::test_user_input("queued user"),
            },
        )
        .await
        .unwrap();
    // End busy turn with Cancelled!
    let cancelled = CanonicalAgentEvent {
        identity: busy_id,
        sequence: busy_commit.events.last().unwrap().event.sequence + 1,
        occurred_at: chrono::Utc::now().timestamp(),
        payload: CanonicalAgentEventPayload::TurnFailed(talos_agent_api::AgentTurnFailed {
            error: TalosError::new(talos_error::ErrorCode::Cancelled, "cancelled by user")
                .to_api_error(),
            retryable: false,
        }),
    };
    crate::test_worker::seed_worker_events(
        service.sessions.as_ref(),
        &store,
        &journal,
        vec![cancelled],
        None,
    )
    .await;
    assert_eq!(service.recover_embedded_session_queues().await.unwrap(), 0);
    assert_eq!(
        service.message_queue.list("alice").unwrap().messages.len(),
        1
    );

    // 3. Normal turn completion: verify Disabled & Selected(other) scopes skip recovery, then All dispatches!
    let (ok_id, ok_commit) = admitted(
        &service,
        &store,
        &journal,
        None,
        crate::test_support::test_user_input("normal"),
    )
    .await;
    normal_end(&service, &store, &journal, ok_id, ok_commit).await;

    service.set_session_scan_scope(agent_protocol::SessionScanScope::Disabled);
    assert_eq!(service.recover_embedded_session_queues().await.unwrap(), 0);

    service.set_session_scan_scope(agent_protocol::SessionScanScope::Selected);
    service.turns.select_session_for_scan("other-session");
    assert_eq!(service.recover_embedded_session_queues().await.unwrap(), 0);

    service.set_session_scan_scope(agent_protocol::SessionScanScope::All);
    assert_eq!(service.recover_embedded_session_queues().await.unwrap(), 1);
    assert!(service
        .message_queue
        .list("alice")
        .unwrap()
        .messages
        .is_empty());

    // 4. Stopping (`begin_execution_drain`) prevents any further recovery.
    service.begin_execution_drain();
    assert_eq!(service.recover_embedded_session_queues().await.unwrap(), 0);
}

struct CancelWorkerDeliveryDuringSkillPrep {
    journal: Arc<WorkerExecutionStore>,
    /// Number of `resolve` calls to skip before injecting a cancelled Worker delivery per session.
    /// Goal resolves once (`continue_goal`), while Loop resolves once in `scan` and once in
    /// `prepare_queued_automation` (after `try_dispatch_next` passes `can_auto_dispatch`).
    trigger_on_call: Mutex<std::collections::HashMap<String, usize>>,
}

impl AutomationSkillResolver for CancelWorkerDeliveryDuringSkillPrep {
    fn resolve<'a>(
        &'a self,
        session: &'a talos_store::session::SessionRecord,
        mode: AutomationMode,
    ) -> futures_util::future::BoxFuture<'a, TalosResult<SkillSelector>> {
        Box::pin(async move {
            let should_cancel = {
                let mut map = self.trigger_on_call.lock().unwrap();
                match map.get_mut(&session.id) {
                    Some(remaining) if *remaining > 1 => {
                        *remaining -= 1;
                        false
                    }
                    Some(remaining) if *remaining == 1 => {
                        *remaining = 0;
                        true
                    }
                    _ => false,
                }
            };
            if should_cancel {
                seed_unprojected_cancelled_worker_delivery(
                    &self.journal,
                    &session.id,
                    &format!("resolver-pause-d1-{}", session.id),
                )
                .await;
            }
            Ok(SkillSelector::selection(
                mode.skill_name(),
                format!("/verified-system/{}/SKILL.md", mode.skill_name()),
            ))
        })
    }
}

#[tokio::test]
async fn worker_delivery_cancellation_during_skill_resolver_pause_blocks_loop_and_goal_and_preserves_explicit_restart(
) {
    let (service, store, journal) = test_application_with_worker(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
    )
    .await;
    let owner_dir = tempfile::tempdir().unwrap();
    service.set_session_owner(talos_run_control::SessionOwner::new(
        owner_dir.path().to_path_buf(),
        talos_error::SessionOwnerKind::Server,
    ));
    let port = TestEmbeddedDeliveryPort::new(journal.clone());
    service.set_embedded_session_delivery_port(port.clone());
    service.reconcile_session_queue_owner().await.unwrap();

    let resolver = Arc::new(CancelWorkerDeliveryDuringSkillPrep {
        journal: journal.clone(),
        trigger_on_call: Mutex::new(std::collections::HashMap::from([
            ("alice".to_owned(), 1),
            ("bob".to_owned(), 2),
        ])),
    });
    service
        .install_session_automation(store.automation_store(), resolver)
        .unwrap();
    for (id, user) in [("alice", "alice"), ("bob", "bob")] {
        service
            .create_session(
                &Actor::regular(user),
                create_session_params(id, request_source(), None),
            )
            .await
            .unwrap();
    }
    seed_idle_alice(&service, &store, &journal).await;
    let (bob_id, bob_commit) = {
        let identity = AgentTurnRef::new("bob", format!("test-turn-{}", uuid::Uuid::new_v4()));
        let message = crate::turn::completed_agent_user_input(
            &identity.turn_id,
            &format!("input-{}", identity.turn_id),
            crate::test_support::test_user_input("seed bob"),
            chrono::Utc::now().timestamp(),
        )
        .unwrap();
        let commit = crate::test_worker::seed_worker_events_with_origin(
            service.sessions.as_ref(),
            &store,
            &journal,
            crate::test_support::canonical_user_admission(identity.clone(), message, 1, true),
            None,
            None,
        )
        .await;
        (identity, commit)
    };
    normal_end(&service, &store, &journal, bob_id, bob_commit).await;

    let now = chrono::Utc::now().timestamp();
    let db = store.automation_store();
    db.create_goal(&goal("g-resolver-race", "alice", GoalStatus::Active), None)
        .await
        .unwrap();
    let mut bob_loop = task("l-resolver-race", LoopSchedule::ModelDecided {});
    bob_loop.session_id = "bob".into();
    bob_loop.next_due_at = Some(now - 1);
    db.create_loop(&bob_loop).await.unwrap();

    // No cancellation exists before scan_session_loops; D1 executes and cancels in Worker
    // during asynchronous Skill resolution (after scan_session_loops's initial refresh).
    service.scan_session_loops(now).await.unwrap();

    for session_id in ["alice", "bob"] {
        assert!(store
            .get_agent_active_turn(session_id)
            .await
            .unwrap()
            .is_none());
        let latest = store
            .get_latest_agent_dispatch_boundary_event(session_id)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            &latest.event.payload,
            CanonicalAgentEventPayload::TurnFailed(failed)
                if failed.error.code == talos_error::ErrorCode::Cancelled
        ));
        assert_eq!(
            journal
                .terminal_events(session_id, None, 10)
                .await
                .unwrap()
                .len(),
            2
        );
    }
    assert_eq!(
        db.goal("g-resolver-race").await.unwrap().status,
        GoalStatus::Active
    );
    assert_eq!(
        db.loop_task("l-resolver-race").await.unwrap().status,
        LoopStatus::Active
    );

    // Pause and explicitly resume Goal after a fresh unprojected Worker cancellation:
    // 1. Holding the same-process delivery gate blocks automation submission with Conflict.
    service
        .execute_automation(
            &Actor::regular("alice"),
            AutomationRequest {
                session_id: "alice".into(),
                action: AutomationAction::Goal {
                    action: GoalAction::Pause {
                        goal_id: "g-resolver-race".into(),
                    },
                },
            },
        )
        .await
        .unwrap();
    seed_unprojected_cancelled_worker_delivery(&journal, "alice", "d1-before-explicit-resume")
        .await;
    let held_gate = port.try_acquire_session_delivery_gate("alice").unwrap();
    service
        .execute_automation(
            &Actor::regular("alice"),
            AutomationRequest {
                session_id: "alice".into(),
                action: AutomationAction::Goal {
                    action: GoalAction::Resume {
                        goal_id: "g-resolver-race".into(),
                    },
                },
            },
        )
        .await
        .unwrap();
    assert!(
        store
            .get_agent_active_turn("alice")
            .await
            .unwrap()
            .is_none(),
        "held delivery gate must serialize against automation submission"
    );
    assert_eq!(
        db.goal("g-resolver-race").await.unwrap().status,
        GoalStatus::Active
    );
    drop(held_gate);

    // 2. Once the delivery gate is released, explicit dispatch authority is preserved and succeeds.
    let session = store.get_session_record("alice").await.unwrap().unwrap();
    service.turns.continue_goal(session, false).await.unwrap();
    assert!(store
        .get_agent_active_turn("alice")
        .await
        .unwrap()
        .is_some());
}

#[tokio::test]
async fn embedded_add_queued_message_sees_fresh_worker_cancellation_before_auto_dispatch() {
    let (service, store, journal) = fixture_with_worker().await;
    let owner_dir = tempfile::tempdir().unwrap();
    service.set_session_owner(talos_run_control::SessionOwner::new(
        owner_dir.path().to_path_buf(),
        talos_error::SessionOwnerKind::Server,
    ));
    let port = TestEmbeddedDeliveryPort::new(journal.clone());
    service.set_embedded_session_delivery_port(port);
    service.reconcile_session_queue_owner().await.unwrap();

    seed_idle_alice(&service, &store, &journal).await;

    // Commit a cancelled Worker-local delivery without any client refresh.
    seed_unprojected_cancelled_worker_delivery(&journal, "alice", "d1-user-queue-cancel").await;

    // Immediate try_dispatch_next after add_queued_message must project the fresh Worker
    // cancellation and retain the queued User message instead of auto-dispatching past it.
    let queue = service
        .add_queued_message(
            &Actor::regular("alice"),
            MessageQueueAddRequest {
                session_id: "alice".into(),
                input: crate::test_support::test_user_input("queued user after cancel"),
            },
        )
        .await
        .unwrap();
    assert_eq!(queue.messages.len(), 1);
    assert!(store
        .get_agent_active_turn("alice")
        .await
        .unwrap()
        .is_none());
    let latest = store
        .get_latest_agent_dispatch_boundary_event("alice")
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        &latest.event.payload,
        CanonicalAgentEventPayload::TurnFailed(failed)
            if failed.error.code == talos_error::ErrorCode::Cancelled
    ));

    // Explicit manual start of the queued User message still succeeds.
    service
        .start_queued_message(
            &Actor::regular("alice"),
            MessageQueueStartRequest {
                session_id: "alice".into(),
                message_id: None,
            },
        )
        .await
        .unwrap();
    assert!(store
        .get_agent_active_turn("alice")
        .await
        .unwrap()
        .is_some());
}
