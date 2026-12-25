//! A foreign owner protects both unread execution events and already-projected settlements.
use super::*;
use agent_protocol::AgentSessionEventCursor;
use talos_error::SessionOwnerKind;
use talos_run_control::{SessionLease, SessionOwner};

const A: &str = "session-a";

// Leave the first terminal delivered and the second unread; both are billed locally.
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
    assert_eq!(
        fixture
            .service
            .events
            .event_service()
            .delivery_cursor(A)
            .await
            .unwrap()
            .as_ref(),
        Some(projected)
    );
    let pending = fixture
        .service
        .events
        .event_service()
        .pending_settlements(A)
        .await
        .unwrap();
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
    let completed = history
        .replay
        .events
        .iter()
        .filter_map(|row| row.event.agent_event())
        .filter(|event| event.payload.is_terminal())
        .collect::<Vec<_>>();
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
    for event in &events {
        reducer.apply(event.clone()).unwrap();
    }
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
    let _reservation = fixture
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

    let automation = talos_store::SqliteExecutionAutomationStore::new(fixture.journal.clone());
    automation
        .register_session(&fixture.actor.user_id, &context, false, &peer)
        .await
        .unwrap();
    let now = chrono::Utc::now().timestamp();
    let goal = talos_types::SessionGoal {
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
    };
    automation.create_goal(&goal, None).await.unwrap();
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
    let cursor = fixture
        .service
        .events
        .event_service()
        .delivery_cursor(session_id)
        .await
        .unwrap();
    let pending = fixture
        .service
        .events
        .event_service()
        .pending_settlements(session_id)
        .await
        .unwrap()
        .len();
    let titles: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM session_title_results WHERE session_id = ?")
            .bind(session_id)
            .fetch_one(pool)
            .await
            .unwrap();
    let model_usage = fixture
        .journal
        .profile_store()
        .model_usage(&fixture.actor.user_id, 10)
        .await
        .unwrap();
    let execution_events: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM execution_events WHERE session_id = ?")
            .bind(session_id)
            .fetch_one(pool)
            .await
            .unwrap();
    let has_local_delivery = fixture.service.turns().has_local_delivery(session_id);
    (
        cursor,
        pending,
        titles,
        model_usage,
        execution_events,
        has_local_delivery,
    )
}

async fn exercise_all_reads(fixture: &Fixture, session_id: &str) {
    for _ in 0..2 {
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

        let subscription = fixture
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
        assert_eq!(subscription.replay, recovered.replay);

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

    let locks = tempfile::tempdir().unwrap();
    fixture
        .service
        .set_session_owner(SessionOwner::new(locks.path(), SessionOwnerKind::Desktop));

    let before = snapshot_mutable_state(&fixture, A).await;
    assert_eq!(before.0.as_ref(), Some(&projected));
    assert_eq!(before.1, 1);
    assert_eq!(before.2, 0);
    assert!(!before.5);

    // Owner calls all read paths repeatedly without holding a foreign lock.
    exercise_all_reads(&fixture, A).await;
    assert_eq!(snapshot_mutable_state(&fixture, A).await, before);

    // Peer holds the SessionOwner lock while Desktop repeats all read paths.
    let _foreign = hold_a(&fixture.service, locks.path());
    exercise_all_reads(&fixture, A).await;
    assert_eq!(snapshot_mutable_state(&fixture, A).await, before);
}
