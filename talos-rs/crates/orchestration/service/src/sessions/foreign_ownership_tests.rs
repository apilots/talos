//! A foreign owner protects both unread execution events and already-projected settlements.
use super::*;
use agent_protocol::AgentSessionEventCursor;
use talos_error::SessionOwnerKind;
use talos_run_control::{SessionLease, SessionOwner};

const A: &str = "session-a";

async fn backlog(fixture: &Fixture) -> AgentSessionEventCursor {
    let first = fixture.finished_source(A).await;
    fixture.project(&first).await;
    let projected = fixture
        .service
        .events
        .event_service()
        .delivery_cursor(A)
        .await
        .unwrap()
        .unwrap();
    fixture
        .finished_turn(A, "second-turn", "second-input")
        .await;
    projected
}

async fn assert_backlog_untouched(fixture: &Fixture, projected: &AgentSessionEventCursor) {
    let ev = fixture.service.events.event_service();
    assert_eq!(
        ev.delivery_cursor(A).await.unwrap().as_ref(),
        Some(projected)
    );
    let pending = ev.pending_settlements(A).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(&pending[0].cursor, projected);
    assert_eq!(fixture.usage(A).await, (2, 10));
}

fn hold_a(service: &TalosService, locks: &std::path::Path) -> SessionLease {
    let tui = SessionOwner::new(locks, SessionOwnerKind::Tui);
    service.set_session_owner(SessionOwner::new(locks, SessionOwnerKind::Desktop));
    tui.pin(A).unwrap()
}

#[tokio::test]
async fn foreign_timeline_reads_replay_execution_facts_without_advancing_delivery() {
    let fixture = Fixture::new().await;
    let projected = backlog(&fixture).await;
    let locks = tempfile::tempdir().unwrap();
    let _foreign = hold_a(&fixture.service, locks.path());

    let history = fixture
        .service
        .recover_timeline(
            &fixture.actor,
            talos_types::RecoverTimelineRequest {
                session_id: A.into(),
                after_event_id: None,
                replay_limit: Some(64),
            },
        )
        .await
        .unwrap();
    let completed: Vec<_> = history
        .replay
        .events
        .iter()
        .filter_map(|row| row.event.agent_event())
        .filter(|event| event.payload.is_terminal())
        .collect();
    assert_eq!(completed.len(), 2);
    assert_eq!(completed[1].identity.turn_id, "second-turn");
    assert_backlog_untouched(&fixture, &projected).await;

    let subscription = fixture
        .service
        .open_timeline_subscription(
            &fixture.actor,
            talos_types::SubscribeTimelineRequest {
                session_id: A.into(),
                turn_id: None,
                since_event_id: None,
                replay_limit: Some(64),
                close_when_idle: None,
                close_on_terminal: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(subscription.replay, history.replay);
    assert_backlog_untouched(&fixture, &projected).await;
}

async fn seed_orphan_active_turn_and_due_goal(fixture: &Fixture, session_id: &str) {
    let record = fixture
        .service
        .sessions
        .load_record(session_id)
        .await
        .unwrap()
        .unwrap();
    let orphan_id = AgentTurnRef::new(session_id, "orphan-turn");
    let mut context = fixture
        .service
        .sessions
        .build_agent_context(&record, orphan_id.clone())
        .await
        .unwrap();
    context.history_cursor = None;
    let scope = context.session.clone();
    let input = crate::turns::completed_agent_user_input(
        &orphan_id.turn_id,
        "orphan-input",
        crate::test_support::test_user_input("orphan work"),
        1_700_000_010,
    )
    .unwrap();
    let events =
        crate::test_support::canonical_user_admission(orphan_id.clone(), input.clone(), 1, true);
    let command = AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            session_input: None,
            context: context.clone(),
            input,
            subagent_limit: None,
            command: None,
            automation_origin: None,
            intent: agent_protocol::AgentRunIntent::Start,
        }),
    };
    let mut reducer = agent_protocol::AgentEventReducer::new(orphan_id.clone());
    events
        .iter()
        .for_each(|e| reducer.apply(e.clone()).unwrap());
    fixture
        .journal
        .admit(&scope, &command, events, &reducer.checkpoint())
        .await
        .unwrap();

    let state = fixture
        .journal
        .execution_state(&scope)
        .await
        .unwrap()
        .unwrap();
    let peer = fixture.service.turns().core.require_peer_id().unwrap();
    let mut reservation = fixture
        .service
        .turns()
        .session_gate()
        .reserve(
            &scope,
            &orphan_id,
            &peer,
            &state.history_cursor,
            crate::turns::session_gate::RunAdmission::NewTurn,
        )
        .unwrap();

    // A dropped unconsumed reservation would remove the very marker we need to protect.
    reservation.consuming(&orphan_id).unwrap();
    drop(reservation);
    let automation = talos_store::SqliteExecutionAutomationStore::new(fixture.journal.clone());
    automation
        .register_session(&fixture.actor.user_id, &context, false, &peer)
        .await
        .unwrap();
    let now = chrono::Utc::now().timestamp();
    automation
        .create_goal(
            &talos_types::SessionGoal {
                id: "due-goal".into(),
                session_id: session_id.into(),
                objective: "Do work".into(),
                objective_revision: 1,
                status: talos_types::GoalStatus::Active,
                pause_reason: None,
                reason: None,
                completion_evidence: None,
                latest_turn_id: None,
                tokens_used: 0,
                token_budget: None,
                created_at: now - talos_types::AUTOMATION_INITIAL_DELAY_SECONDS - 10,
                updated_at: now - talos_types::AUTOMATION_INITIAL_DELAY_SECONDS - 10,
            },
            None,
        )
        .await
        .unwrap();
}

async fn snapshot_mutable_state(
    fixture: &Fixture,
    session_id: &str,
) -> (
    Option<AgentSessionEventCursor>,
    usize,
    i64,
    Vec<talos_store::profile::ProfileModelUsageSummary>,
    i64,
    bool,
) {
    use talos_store::profile::ProfileStore;
    let pool = talos_store::test_fixtures::pool(&fixture.journal);
    let ev = fixture.service.events.event_service();
    (
        ev.delivery_cursor(session_id).await.unwrap(),
        ev.pending_settlements(session_id).await.unwrap().len(),
        sqlx::query_scalar("SELECT COUNT(*) FROM session_title_results WHERE session_id = ?")
            .bind(session_id)
            .fetch_one(pool)
            .await
            .unwrap(),
        fixture
            .journal
            .profile_store()
            .model_usage(&fixture.actor.user_id, 10)
            .await
            .unwrap(),
        sqlx::query_scalar("SELECT COUNT(*) FROM execution_events WHERE session_id = ?")
            .bind(session_id)
            .fetch_one(pool)
            .await
            .unwrap(),
        fixture.service.turns().has_local_delivery(session_id),
    )
}

async fn exercise_all_reads(fixture: &Fixture, session_id: &str) {
    use talos_types::{AutomationAction, AutomationRequest, GoalAction, LoopAction};
    for _ in 0..2 {
        let queue = fixture
            .service
            .list_message_queue(
                &fixture.actor,
                talos_types::MessageQueueListRequest {
                    session_id: session_id.into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(queue.messages.len(), 1);
        let snapshot = fixture
            .service
            .session_automation(&fixture.actor, session_id)
            .await
            .unwrap();
        assert_eq!(snapshot.goal.as_ref().unwrap().id, "due-goal");
        for action in [
            AutomationAction::Goal {
                action: GoalAction::Read {},
            },
            AutomationAction::Loop {
                action: LoopAction::List {},
            },
        ] {
            let result = fixture
                .service
                .execute_automation(
                    &fixture.actor,
                    AutomationRequest {
                        session_id: session_id.into(),
                        action,
                    },
                )
                .await
                .unwrap();
            assert_eq!(result.snapshot, snapshot);
        }
        let page = fixture
            .service
            .list_automation(
                &fixture.actor,
                talos_types::AutomationListRequest {
                    session_id: Some(session_id.into()),
                    scope: talos_types::AutomationListScope::Unfinished,
                    cursor: None,
                    limit: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(page.data.len(), 1);
        let recovered = fixture
            .service
            .recover_timeline(
                &fixture.actor,
                talos_types::RecoverTimelineRequest {
                    session_id: session_id.into(),
                    after_event_id: None,
                    replay_limit: Some(64),
                },
            )
            .await
            .unwrap();
        assert!(!recovered.replay.events.is_empty());
        let sub = fixture
            .service
            .open_timeline_subscription(
                &fixture.actor,
                talos_types::SubscribeTimelineRequest {
                    session_id: session_id.into(),
                    turn_id: None,
                    since_event_id: None,
                    replay_limit: Some(64),
                    close_when_idle: Some(true),
                    close_on_terminal: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(sub.replay, recovered.replay);
        let active = fixture
            .service
            .get_active_turn(&fixture.actor, session_id)
            .await
            .unwrap();
        assert_eq!(
            active
                .active_turn
                .as_ref()
                .map(|t| t.active_turn.identity.turn_id.as_str()),
            Some("orphan-turn")
        );
        let history = fixture
            .service
            .get_session_history(
                &fixture.actor,
                talos_types::SessionHistoryRequest {
                    passive: false,
                    session_id: session_id.into(),
                    cursor: None,
                    limit: Some(32),
                    sort: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(history.data.len(), 2);
    }
}

#[tokio::test]
async fn repeated_owner_and_peer_reads_never_advance_delivery_settle_recover_or_start_turns() {
    let fixture = Fixture::new().await;
    let projected = backlog(&fixture).await;
    seed_orphan_active_turn_and_due_goal(&fixture, A).await;
    fixture
        .service
        .install_session_automation(fixture.product.automation_store())
        .unwrap();
    fixture
        .service
        .turns()
        .queue
        .messages
        .add(A, crate::test_support::test_user_input("queued"))
        .unwrap();
    let scope = fixture.journal.session_scope(A).await.unwrap().unwrap();
    let marker = fixture.service.turns().session_gate().read(&scope).unwrap();
    assert_eq!(marker.active_turn.as_ref().unwrap().turn_id, "orphan-turn");
    let automation = talos_store::SqliteExecutionAutomationStore::new(fixture.journal.clone());
    let receipts = automation.pending_settlements(Some(A)).await.unwrap();

    let locks = tempfile::tempdir().unwrap();
    fixture
        .service
        .set_session_owner(SessionOwner::new(locks.path(), SessionOwnerKind::Desktop));

    let before = snapshot_mutable_state(&fixture, A).await;
    assert_eq!(before.0.as_ref(), Some(&projected));
    assert_eq!((before.1, before.2, before.5), (1, 0, false));

    exercise_all_reads(&fixture, A).await;
    assert_eq!(snapshot_mutable_state(&fixture, A).await, before);

    assert_eq!(
        fixture.service.turns().session_gate().read(&scope).unwrap(),
        marker
    );
    assert_eq!(
        automation.pending_settlements(Some(A)).await.unwrap(),
        receipts
    );
    assert_eq!(std::fs::read_dir(locks.path()).unwrap().count(), 0);
    let foreign = hold_a(&fixture.service, locks.path());
    exercise_all_reads(&fixture, A).await;
    assert_eq!(snapshot_mutable_state(&fixture, A).await, before);
    assert_eq!(
        fixture.service.turns().session_gate().read(&scope).unwrap(),
        marker
    );
    assert_eq!(
        automation.pending_settlements(Some(A)).await.unwrap(),
        receipts
    );
    drop(foreign);
    // An explicit owner maintenance pass still performs recovery.
    assert!(fixture
        .service
        .turns()
        .reconcile_session_delivery_if_owned(A)
        .await
        .unwrap());
    assert!(fixture
        .journal
        .active_turn_state(A)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn automation_reads_do_not_register_an_unbound_session() {
    let f = Fixture::new().await;
    f.service
        .install_session_automation(f.product.automation_store())
        .unwrap();
    f.service.create_http_session(&f.actor, A).await.unwrap();
    let store = talos_store::SqliteExecutionAutomationStore::new(f.journal.clone());
    assert!(store.binding(A).await.unwrap().is_none());
    for action in [
        talos_types::AutomationAction::Goal {
            action: talos_types::GoalAction::Read {},
        },
        talos_types::AutomationAction::Loop {
            action: talos_types::LoopAction::List {},
        },
    ] {
        f.service
            .execute_automation(
                &f.actor,
                talos_types::AutomationRequest {
                    session_id: A.into(),
                    action,
                },
            )
            .await
            .unwrap();
        assert!(store.binding(A).await.unwrap().is_none());
    }
}
