//! Cross-owner delivery priority, async preparation races, production User queue lifecycle,
//! worker projection ACK recovery, lost publication retry, remote compatibility, and scan selection.

use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use talos_agent_store::{
    WorkerDeliveryInput, WorkerDeliveryLimits, WorkerDeliveryPreparationOutcome,
    WorkerDeliveryPreparedContext, WorkerDeliveryRequester, WorkerDeliveryReservationRequest,
    WorkerExecutionStore,
};

use crate::{EmbeddedDeliveryFuture, EmbeddedSessionDeliveryGuard, EmbeddedSessionDeliveryPort};

struct PublishGate {
    /// Fires when the target publish call arrives.
    entered: tokio::sync::oneshot::Sender<agent_protocol::SessionQueuePriorityUpdate>,
    /// Caller sends `Ok(true)` to fail the publish, `Ok(false)` to proceed normally.
    release: tokio::sync::oneshot::Receiver<bool>,
    /// Match only updates with `queue_held == match_held`.
    match_held: bool,
    /// When true, commit to Worker before pausing on `release` (simulates lost reply / post-commit cancel).
    commit_before_wait: bool,
}

struct TestDeliveryGateGuard {
    in_flight: Arc<Mutex<std::collections::HashSet<String>>>,
    session_id: String,
}

impl Drop for TestDeliveryGateGuard {
    fn drop(&mut self) {
        self.in_flight.lock().unwrap().remove(&self.session_id);
    }
}

struct TestEmbeddedDeliveryPort {
    journal: Arc<WorkerExecutionStore>,
    delivery_gate: Arc<Mutex<std::collections::HashSet<String>>>,
    fail_next_publish: AtomicBool,
    lost_reply_next_publish: AtomicBool,
    publish_calls: AtomicUsize,
    publish_gate: Mutex<Option<PublishGate>>,
    last_scope: Mutex<Option<agent_protocol::SessionScanScope>>,
    selected_sessions: Mutex<Vec<String>>,
}

impl TestEmbeddedDeliveryPort {
    fn new(journal: Arc<WorkerExecutionStore>) -> Arc<Self> {
        Arc::new(Self {
            journal,
            delivery_gate: Arc::new(Mutex::new(std::collections::HashSet::new())),
            fail_next_publish: AtomicBool::new(false),
            lost_reply_next_publish: AtomicBool::new(false),
            publish_calls: AtomicUsize::new(0),
            publish_gate: Mutex::new(None),
            last_scope: Mutex::new(None),
            selected_sessions: Mutex::new(Vec::new()),
        })
    }

    fn arm_publish_gate(
        &self,
        match_held: bool,
        commit_before_wait: bool,
    ) -> (
        tokio::sync::oneshot::Receiver<agent_protocol::SessionQueuePriorityUpdate>,
        tokio::sync::oneshot::Sender<bool>,
    ) {
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        *self.publish_gate.lock().unwrap() = Some(PublishGate {
            entered: entered_tx,
            release: release_rx,
            match_held,
            commit_before_wait,
        });
        (entered_rx, release_tx)
    }
}

impl EmbeddedSessionDeliveryPort for TestEmbeddedDeliveryPort {
    fn reserve_client_delivery<'a>(
        &'a self,
        _user_id: &'a str,
        _request: talos_types::SessionSendRequest,
        _context: &'a agent_protocol::AgentContext,
    ) -> EmbeddedDeliveryFuture<'a, talos_error::TalosResult<talos_types::SessionSendResponse>>
    {
        Box::pin(async {
            Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Test port does not send client deliveries.",
            ))
        })
    }

    fn claim_session_queue_owner<'a>(
        &'a self,
        owner_id: &'a str,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<u64>> {
        Box::pin(async move { self.journal.claim_session_queue_owner(owner_id).await })
    }

    fn publish_session_queue_priority<'a>(
        &'a self,
        update: agent_protocol::SessionQueuePriorityUpdate,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<()>> {
        Box::pin(async move {
            self.publish_calls.fetch_add(1, Ordering::SeqCst);
            let gate = {
                let mut guard = self.publish_gate.lock().unwrap();
                if guard
                    .as_ref()
                    .is_some_and(|g| g.match_held == update.queue_held)
                {
                    guard.take()
                } else {
                    None
                }
            };
            let mut committed = false;
            if let Some(gate) = gate {
                if gate.commit_before_wait {
                    self.journal.publish_session_queue_priority(&update).await?;
                    committed = true;
                }
                let _ = gate.entered.send(update.clone());
                if gate.release.await.unwrap_or(false) {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "injected gated queue priority publish failure",
                    ));
                }
            }
            if self.lost_reply_next_publish.swap(false, Ordering::SeqCst) {
                if !committed {
                    self.journal.publish_session_queue_priority(&update).await?;
                }
                return Err(TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    "injected lost-reply queue priority publish failure",
                ));
            }
            if self.fail_next_publish.swap(false, Ordering::SeqCst) {
                return Err(TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    "injected transient queue priority publish failure",
                ));
            }
            if !committed {
                self.journal.publish_session_queue_priority(&update).await?;
            }
            Ok(())
        })
    }

    fn reconcile_session_queue_owner<'a>(
        &'a self,
        reconcile: agent_protocol::SessionQueueOwnerReconcile,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<()>> {
        Box::pin(async move {
            self.journal
                .reconcile_session_queue_owner(&reconcile)
                .await
                .map(|_| ())
        })
    }

    fn release_session_queue_owner<'a>(
        &'a self,
        owner_id: &'a str,
        owner_epoch: u64,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<()>> {
        Box::pin(async move {
            self.journal
                .release_session_queue_owner(owner_id, owner_epoch)
                .await
                .map(|_| ())
        })
    }

    fn has_pending_session_delivery<'a>(
        &'a self,
        session_id: &'a str,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<bool>> {
        Box::pin(async move {
            self.journal
                .has_pending_delivery_for_session(session_id)
                .await
        })
    }

    fn try_acquire_session_delivery_gate(
        &self,
        session_id: &str,
    ) -> Option<EmbeddedSessionDeliveryGuard> {
        let mut guard = self.delivery_gate.lock().unwrap();
        if !guard.insert(session_id.to_owned()) {
            return None;
        }
        Some(Box::new(TestDeliveryGateGuard {
            in_flight: self.delivery_gate.clone(),
            session_id: session_id.to_owned(),
        }))
    }

    fn acquire_session_delivery_gate<'a>(
        &'a self,
        session_id: &'a str,
    ) -> EmbeddedDeliveryFuture<'a, EmbeddedSessionDeliveryGuard> {
        Box::pin(async move {
            self.try_acquire_session_delivery_gate(session_id)
                .expect("test gate available")
        })
    }

    fn set_delivery_scan_scope(&self, scope: agent_protocol::SessionScanScope) {
        *self.last_scope.lock().unwrap() = Some(scope);
    }

    fn select_delivery_scan_session(&self, session_id: &str) {
        self.selected_sessions
            .lock()
            .unwrap()
            .push(session_id.to_owned());
    }
}

struct ReserveDeliveryDuringSkillPrep {
    journal: Arc<WorkerExecutionStore>,
    counter: AtomicUsize,
}

impl AutomationSkillResolver for ReserveDeliveryDuringSkillPrep {
    fn resolve<'a>(
        &'a self,
        session: &'a talos_store::session::SessionRecord,
        mode: AutomationMode,
    ) -> futures_util::future::BoxFuture<'a, TalosResult<SkillSelector>> {
        Box::pin(async move {
            let n = self.counter.fetch_add(1, Ordering::SeqCst);
            self.journal
                .reserve_delivery(
                    &WorkerDeliveryReservationRequest {
                        requester: WorkerDeliveryRequester::Client {
                            user_id: session.user_id.clone(),
                            client_request_id: format!("race-delivery-{n}"),
                        },
                        target_session_id: session.id.clone(),
                        input: WorkerDeliveryInput::Text {
                            text: format!("delivery beats automation #{n}"),
                        },
                        authorization_boundary: None,
                    },
                    WorkerDeliveryLimits::default(),
                )
                .await?;
            Ok(SkillSelector::selection(
                mode.skill_name(),
                format!("/verified-system/{}/SKILL.md", mode.skill_name()),
            ))
        })
    }
}

fn default_prepared_context() -> WorkerDeliveryPreparedContext {
    WorkerDeliveryPreparedContext {
        history_cursor: None,
        project_id: None,
        working_directory: None,
        environment: None,
        model: None,
        model_selection: ModelSelection::without_reasoning(ModelRef {
            provider: "test".into(),
            id: "test".into(),
        }),
        permission_mode: None,
    }
}

async fn seed_idle_alice(
    service: &TalosService,
    store: &DatabaseSessionStore,
    journal: &WorkerExecutionStore,
) {
    let (identity, commit) = admitted(
        service,
        store,
        journal,
        None,
        crate::test_support::test_user_input("seed session"),
    )
    .await;
    normal_end(service, store, journal, identity, commit).await;
}

#[tokio::test]
async fn delivery_committed_during_goal_and_loop_skill_preparation_blocks_automation_in_worker_tx()
{
    let (service, store, journal) = test_application_with_worker(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
    )
    .await;
    let port = TestEmbeddedDeliveryPort::new(journal.clone());
    service.set_embedded_session_delivery_port(port);
    service.reconcile_session_queue_owner().await.unwrap();

    service
        .install_session_automation(
            store.automation_store(),
            Arc::new(ReserveDeliveryDuringSkillPrep {
                journal: journal.clone(),
                counter: AtomicUsize::new(0),
            }),
        )
        .unwrap();
    service
        .create_session(
            &Actor::regular("alice"),
            create_session_params("alice", request_source(), None),
        )
        .await
        .unwrap();
    seed_idle_alice(&service, &store, &journal).await;

    let db = store.automation_store();
    db.create_goal(&goal("g-race", "alice", GoalStatus::Active), None)
        .await
        .unwrap();
    let session = store.get_session_record("alice").await.unwrap().unwrap();

    // 1. Goal starts with 0 pending deliveries; delivery commits during Skill prep -> Worker SQLite
    // transaction rejects Goal with Conflict, leaving Goal Active (not ExecutionFailed).
    let err = service
        .turns
        .continue_goal(session.clone(), false)
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::Conflict));
    assert!(store
        .get_agent_active_turn("alice")
        .await
        .unwrap()
        .is_none());
    assert_eq!(db.goal("g-race").await.unwrap().status, GoalStatus::Active);
    assert!(journal
        .has_pending_delivery_for_session("alice")
        .await
        .unwrap());
    assert!(service
        .message_queue
        .list("alice")
        .unwrap()
        .messages
        .is_empty());

    // 2. Subsequent Goal continuation observes pending delivery directly and defers quietly.
    service
        .turns
        .continue_goal(session.clone(), false)
        .await
        .unwrap();
    assert!(store
        .get_agent_active_turn("alice")
        .await
        .unwrap()
        .is_none());
    assert_eq!(db.goal("g-race").await.unwrap().status, GoalStatus::Active);

    service
        .create_session(
            &Actor::regular("bob"),
            create_session_params("bob", request_source(), None),
        )
        .await
        .unwrap();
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

    // 3. Loop starts with 0 pending deliveries; delivery commits during Skill prep -> Worker SQLite
    // transaction rejects Loop with Conflict, keeping Loop Active & queued in memory.
    let mut bob_loop = task("l-race", LoopSchedule::ModelDecided {});
    bob_loop.session_id = "bob".into();
    db.create_loop(&bob_loop).await.unwrap();
    service
        .message_queue
        .add_loop(
            "bob",
            crate::test_support::test_user_input("Queued Loop"),
            "l-race".into(),
            "occ-1".into(),
        )
        .unwrap();
    let loop_err = service.turns.try_dispatch_next("bob").await.unwrap_err();
    assert!(loop_err.is_code(talos_error::ErrorCode::Conflict));
    assert_eq!(
        db.loop_task("l-race").await.unwrap().status,
        LoopStatus::Active
    );
    assert_eq!(service.message_queue.list("bob").unwrap().messages.len(), 1);

    // 4. Subsequent Loop dispatch observes pending delivery directly and yields without discarding.
    assert!(service
        .turns
        .try_dispatch_next("bob")
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        db.loop_task("l-race").await.unwrap().status,
        LoopStatus::Active
    );
    assert_eq!(service.message_queue.list("bob").unwrap().messages.len(), 1);

    // 5. Manual start cannot bypass Loop read-only / delivery priority rules.
    let manual_err = service
        .start_queued_message(
            &Actor::regular("bob"),
            MessageQueueStartRequest {
                session_id: "bob".into(),
                message_id: None,
            },
        )
        .await
        .unwrap_err();
    assert!(manual_err.is_code(talos_error::ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn user_enqueue_publishes_priority_before_ack_rolls_back_on_failure_and_releases_on_delete() {
    let (service, store, journal) = fixture_with_worker().await;
    let port = TestEmbeddedDeliveryPort::new(journal.clone());
    service.set_embedded_session_delivery_port(port.clone());
    service.reconcile_session_queue_owner().await.unwrap();
    seed_idle_alice(&service, &store, &journal).await;

    // Make alice busy with an active Turn so add_queued_message retains the queued User input.
    let (active_id, active_commit) = admitted(
        &service,
        &store,
        &journal,
        None,
        crate::test_support::test_user_input("busy turn"),
    )
    .await;

    let d1 = journal
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "req-user-prio".into(),
                },
                target_session_id: "alice".into(),
                input: WorkerDeliveryInput::Text {
                    text: "delivery behind user".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // Enqueue User message -> publishes User priority to Worker BEFORE ACK!
    let queue = service
        .add_queued_message(
            &Actor::regular("alice"),
            MessageQueueAddRequest {
                session_id: "alice".into(),
                input: crate::test_support::test_user_input("queued human message"),
            },
        )
        .await
        .unwrap();
    assert_eq!(queue.messages.len(), 1);
    let queued_id = queue.messages[0].id.clone();

    // Even after the busy Turn ends, the published User priority marker blocks delivery!
    normal_end(&service, &store, &journal, active_id, active_commit).await;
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

    // Withdraw User message -> releases priority marker -> delivery becomes Ready!
    let after_delete = service
        .delete_queued_message(
            &Actor::regular("alice"),
            MessageQueueDeleteRequest {
                session_id: "alice".into(),
                message_id: queued_id,
            },
        )
        .await
        .unwrap();
    assert!(after_delete.messages.is_empty());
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

    // If Worker rejects priority publish, add_queued_message fails AND rolls back by exact ID!
    port.fail_next_publish.store(true, Ordering::SeqCst);
    let err = service
        .add_queued_message(
            &Actor::regular("alice"),
            MessageQueueAddRequest {
                session_id: "alice".into(),
                input: crate::test_support::test_user_input("must fail closed"),
            },
        )
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(service
        .message_queue
        .list("alice")
        .unwrap()
        .messages
        .is_empty());

    // Reconcile after reconnect cleanly advances durable epoch and keeps delivery Ready.
    service.reconcile_session_queue_owner().await.unwrap();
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
async fn worker_projection_ack_recovery_and_lost_release_publication_retry_unblock_delivery() {
    let (service, store, journal) = fixture_with_worker().await;
    let port = TestEmbeddedDeliveryPort::new(journal.clone());
    service.set_embedded_session_delivery_port(port.clone());
    service.reconcile_session_queue_owner().await.unwrap();
    seed_idle_alice(&service, &store, &journal).await;

    // 1. Hold alice busy so a real User enqueue stays in message_queue and publishes priority=1.
    let (active_id, active_commit) = admitted(
        &service,
        &store,
        &journal,
        None,
        crate::test_support::test_user_input("busy turn"),
    )
    .await;
    let queue = service
        .add_queued_message(
            &Actor::regular("alice"),
            MessageQueueAddRequest {
                session_id: "alice".into(),
                input: crate::test_support::test_user_input("user turn with lost ACK"),
            },
        )
        .await
        .unwrap();
    let queued_id = queue.messages[0].id.clone();

    let d1 = journal
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "req-ack-recovery".into(),
                },
                target_session_id: "alice".into(),
                input: WorkerDeliveryInput::Text {
                    text: "delivery after ACK recovery".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // End the first turn, then simulate the queued User message admitting AND finishing on the
    // Worker with a lost ACK (written to `journal` only, NOT yet projected to product `store`).
    normal_end(&service, &store, &journal, active_id, active_commit).await;
    let alice_session = store.get_session_record("alice").await.unwrap().unwrap();
    let alice_ctx = service
        .sessions
        .build_agent_session_context(&alice_session)
        .await
        .unwrap();
    let recovered_turn = AgentTurnRef::new("alice", format!("t-rec-{}", uuid::Uuid::new_v4()));
    let recovered_msg = crate::turn::completed_agent_user_input(
        &recovered_turn.turn_id,
        &queued_id,
        crate::test_support::test_user_input("user turn with lost ACK"),
        chrono::Utc::now().timestamp(),
    )
    .unwrap();
    let admission_events = crate::test_support::canonical_user_admission(
        recovered_turn.clone(),
        recovered_msg.clone(),
        1,
        true,
    );
    let next_seq = admission_events.len() as u64 + 1;
    let mut reducer = agent_protocol::AgentEventReducer::new(recovered_turn.clone());
    for event in &admission_events {
        reducer.apply(event.clone()).unwrap();
    }
    journal
        .admit(
            &alice_ctx,
            &agent_protocol::AgentExecutionCommand::Run {
                params: Box::new(agent_protocol::AgentRunParams {
                    subagent_limit: None,
                    context: agent_protocol::AgentContext {
                        tree_identity: talos_types::SessionTreeIdentity::Primary,
                        history_cursor: None,
                        session: alice_ctx.clone(),
                        turn_id: recovered_turn.turn_id.clone(),
                        project_id: None,
                        working_directory: None,
                        environment: None,
                        model: None,
                        model_selection: ModelSelection::without_reasoning(ModelRef {
                            provider: "test".into(),
                            id: "test".into(),
                        }),
                        permission_mode: None,
                    },
                    input: recovered_msg,
                    command: None,
                    automation_origin: None,
                    delivery_input: None,
                    intent: agent_protocol::AgentRunIntent::Start,
                }),
            },
            admission_events,
            &reducer.checkpoint(),
        )
        .await
        .unwrap();
    let completed = talos_agent_api::AgentEvent {
        identity: recovered_turn.clone(),
        sequence: next_seq,
        occurred_at: chrono::Utc::now().timestamp(),
        payload: talos_agent_api::AgentEventPayload::TurnCompleted(
            talos_agent_api::AgentTurnCompleted {
                stop_reason: talos_agent_api::AgentStopReason::EndTurn,
            },
        ),
    };
    reducer.apply(completed.clone()).unwrap();
    journal
        .append(
            &alice_ctx,
            vec![completed],
            &reducer.checkpoint(),
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                memory_usage: Vec::new(),
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();

    // Project the Worker journal through production `worker_projection.rs` (recovering the lost ACK)!
    service
        .turns
        .refresh_worker_state(&alice_session)
        .await
        .unwrap();

    // worker_projection.rs MUST have acknowledged `queued_id` AND released User priority!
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

    // 2. Lost release publication retry: enqueue a User message, inject transient publish failure
    // on delete, verify delivery stays blocked until retry flush, then unblocks after flush!
    let (busy2_id, busy2_commit) = admitted(
        &service,
        &store,
        &journal,
        None,
        crate::test_support::test_user_input("busy 2"),
    )
    .await;
    let q2 = service
        .add_queued_message(
            &Actor::regular("alice"),
            MessageQueueAddRequest {
                session_id: "alice".into(),
                input: crate::test_support::test_user_input("will lose release publish"),
            },
        )
        .await
        .unwrap();
    let q2_id = q2.messages[0].id.clone();
    normal_end(&service, &store, &journal, busy2_id, busy2_commit).await;

    port.fail_next_publish.store(true, Ordering::SeqCst);
    service
        .delete_queued_message(
            &Actor::regular("alice"),
            MessageQueueDeleteRequest {
                session_id: "alice".into(),
                message_id: q2_id,
            },
        )
        .await
        .unwrap();
    // Release publish failed transiently -> Worker still sees priority=1 -> delivery Pending.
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

    // Product-side bounded recovery retries the dirty publication (count=0) -> delivery Ready!
    service.recover_embedded_session_queues().await.unwrap();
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
async fn remote_session_enqueue_preserves_ordinary_behavior_and_scan_selection_propagates() {
    let (service, store, journal) = fixture_with_worker().await;
    let port = TestEmbeddedDeliveryPort::new(journal.clone());
    // Even if embedded priority publication would fail, remote Sessions MUST NOT call it!
    port.fail_next_publish.store(true, Ordering::SeqCst);
    service.set_embedded_session_delivery_port(port.clone());

    // Create a remote-node Session (execution_node_id != "embedded").
    let mut remote_record = store.get_session_record("alice").await.unwrap().unwrap();
    remote_record.id = "remote-alice".into();
    remote_record.execution_node_id = "remote-worker-1".into();
    store.insert_session_record(&remote_record).await.unwrap();

    // Ordinary remote queue add succeeds without hitting embedded priority port or ServiceUnavailable!
    let queue = service
        .add_queued_message(
            &Actor::regular("alice"),
            MessageQueueAddRequest {
                session_id: "remote-alice".into(),
                input: crate::test_support::test_user_input("ordinary remote queue"),
            },
        )
        .await
        .unwrap();
    assert_eq!(queue.messages.len(), 1);
    // Embedded port was NOT touched (`fail_next_publish` is still true!).
    assert!(port.fail_next_publish.load(Ordering::SeqCst));

    // Propagate SessionScanScope::Selected and select_session_for_scan directly to embedded Worker!
    service.set_session_scan_scope(agent_protocol::SessionScanScope::Selected);
    assert_eq!(
        *port.last_scope.lock().unwrap(),
        Some(agent_protocol::SessionScanScope::Selected)
    );
    service.turns.select_session_for_scan("alice");
    assert_eq!(
        port.selected_sessions.lock().unwrap().as_slice(),
        &["alice".to_owned()]
    );
}

async fn reserve_delivery(
    journal: &WorkerExecutionStore,
    session_id: &str,
    client_request_id: &str,
    text: &str,
) -> talos_agent_store::WorkerDeliveryReceipt {
    journal
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: session_id.into(),
                    client_request_id: client_request_id.into(),
                },
                target_session_id: session_id.into(),
                input: WorkerDeliveryInput::Text { text: text.into() },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap()
}

async fn seed_unprojected_cancelled_worker_delivery(
    journal: &WorkerExecutionStore,
    session_id: &str,
    client_request_id: &str,
) {
    let receipt = reserve_delivery(journal, session_id, client_request_id, "local d1").await;
    let prepared = match journal
        .prepare_delivery_admission(
            &receipt.delivery_id,
            session_id,
            true,
            false,
            Ok(default_prepared_context()),
        )
        .await
        .unwrap()
    {
        WorkerDeliveryPreparationOutcome::Ready(prepared) => prepared,
        other => panic!("expected Ready delivery preparation, got {other:?}"),
    };
    let params = prepared.canonical_run_params();
    let identity = AgentTurnRef::new(session_id, params.context.turn_id.clone());
    let admission = crate::test_support::canonical_user_admission(
        identity.clone(),
        params.input.clone(),
        1,
        true,
    );
    let mut reducer = agent_protocol::AgentEventReducer::new(identity.clone());
    for event in &admission {
        reducer.apply(event.clone()).unwrap();
    }
    journal
        .admit(
            &params.context.session,
            &agent_protocol::AgentExecutionCommand::Run {
                params: Box::new(params.clone()),
            },
            admission,
            &reducer.checkpoint(),
        )
        .await
        .unwrap();
    let cancelled = CanonicalAgentEvent {
        identity: identity.clone(),
        sequence: reducer.checkpoint().last_sequence + 1,
        occurred_at: chrono::Utc::now().timestamp() + 1,
        payload: CanonicalAgentEventPayload::TurnFailed(talos_agent_api::AgentTurnFailed {
            error: TalosError::new(
                talos_error::ErrorCode::Cancelled,
                "local delivery cancelled",
            )
            .to_api_error(),
            retryable: false,
        }),
    };
    reducer.apply(cancelled.clone()).unwrap();
    journal
        .append(
            &params.context.session,
            vec![cancelled],
            &reducer.checkpoint(),
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                memory_usage: vec![],
                metrics: reducer.checkpoint().metrics.clone(),
            }),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn worker_local_delivery_cancellation_blocks_automatic_loop_and_goal_without_client_refresh()
{
    let (service, store, journal) = fixture_with_worker().await;
    let owner_dir = tempfile::tempdir().unwrap();
    service.set_session_owner(talos_run_control::SessionOwner::new(
        owner_dir.path().to_path_buf(),
        talos_error::SessionOwnerKind::Server,
    ));
    let port = TestEmbeddedDeliveryPort::new(journal.clone());
    service.set_embedded_session_delivery_port(port);
    service.reconcile_session_queue_owner().await.unwrap();

    // Seed idle "alice" (for Goal) and "bob" (for Loop) with a prior normal EndTurn.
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
    db.create_goal(&goal("g-local-cancel", "alice", GoalStatus::Active), None)
        .await
        .unwrap();
    let mut bob_loop = task("l-local-cancel", LoopSchedule::ModelDecided {});
    bob_loop.session_id = "bob".into();
    bob_loop.next_due_at = Some(now - 1);
    db.create_loop(&bob_loop).await.unwrap();

    // Commit a cancelled Worker-local delivery D1 directly in Worker journal WITHOUT projecting
    // to product store (no canonical active turn, previous EndTurn still visible in product).
    seed_unprojected_cancelled_worker_delivery(&journal, "alice", "d1-alice").await;
    seed_unprojected_cancelled_worker_delivery(&journal, "bob", "d1-bob").await;

    for session_id in ["alice", "bob"] {
        assert!(store
            .get_agent_active_turn(session_id)
            .await
            .unwrap()
            .is_none());
        let before = store
            .get_latest_agent_dispatch_boundary_event(session_id)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            before.event.payload,
            CanonicalAgentEventPayload::TurnCompleted(_)
        ));
    }

    // Without any client refresh, scan_session_loops must project embedded Worker events first,
    // observe the local cancellation, and block both automatic Goal and automatic Loop.
    service.scan_session_loops(now).await.unwrap();

    for session_id in ["alice", "bob"] {
        assert!(store
            .get_agent_active_turn(session_id)
            .await
            .unwrap()
            .is_none());
        let after = store
            .get_latest_agent_dispatch_boundary_event(session_id)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            &after.event.payload,
            CanonicalAgentEventPayload::TurnFailed(failed)
                if failed.error.code == talos_error::ErrorCode::Cancelled
        ));
    }
    // Due Loop was queued by scan but MUST NOT be dispatched past the projected cancellation.
    assert_eq!(service.message_queue.list("bob").unwrap().messages.len(), 1);
    assert_eq!(
        journal
            .terminal_events("alice", None, 10)
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        journal
            .terminal_events("bob", None, 10)
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        db.goal("g-local-cancel").await.unwrap().status,
        GoalStatus::Active
    );
    assert_eq!(
        db.loop_task("l-local-cancel").await.unwrap().status,
        LoopStatus::Active
    );
}

#[path = "delivery_priority_recovery_tests.rs"]
mod recovery_tests;
