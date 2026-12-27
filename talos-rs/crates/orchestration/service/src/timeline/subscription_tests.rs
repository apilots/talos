use crate::test_support::{last_projected_event, ProjectTestEvents, TestExecutionEvents};
use std::sync::Arc;
use std::time::Duration;

use talos_agent_api::{AgentEvent, AgentEventPayload, AgentTurnRef, TimelineCursorStatus};
use talos_store::session::SqliteSessionStore;

use super::TimelineSubscriptionService;
use crate::test_support::{
    admit_empty_user_turn, complete_test_turn, timeline_fixture, DeliveryCommit,
};
use crate::timeline::TimelineEventId;
use crate::{
    TimelineEventService, TimelineSubscribeCommand, TimelineSubscriptionCloseReason,
    TimelineSubscriptionMessage,
};

async fn finish(
    store: &SqliteSessionStore,
    identity: &AgentTurnRef,
    admission: DeliveryCommit,
    occurred_at: i64,
) -> talos_store::session::AgentEventRecord {
    let tail = last_projected_event(admission).event;
    last_projected_event(complete_test_turn(store, identity, tail.sequence + 1, occurred_at).await)
}

async fn fixture() -> (
    Arc<SqliteSessionStore>,
    Arc<TimelineEventService>,
    TimelineSubscriptionService,
) {
    let (store, event_service) = timeline_fixture().await;
    let event_service = Arc::new(event_service);
    let subscription_service = TimelineSubscriptionService::new(event_service.clone());
    (store, event_service, subscription_service)
}

#[tokio::test]
async fn live_subscription_recovers_a_notice_published_after_a_newer_agent_fact() {
    let (store, events, subscriptions) = fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let commit = admit_empty_user_turn(&store, &identity, "message-1").await;
    let mut subscription = subscriptions
        .subscribe(TimelineSubscribeCommand {
            session_id: identity.session_id.clone(),
            turn_id: None,
            after_event_id: Some(TimelineEventId::from_seq(
                commit.events.last().unwrap().event_seq,
            )),
            replay_limit: 1,
            close_when_idle: false,
            close_on_terminal: false,
        })
        .await
        .unwrap();
    let notice = crate::test_support::publish_test_notice(
        &store,
        &events,
        talos_agent_api::TimelineSystemNotice {
            identity: identity.clone(),
            occurred_at: 11,
            notice: talos_agent_api::AgentSystemNotice {
                level: talos_types::TalosTimelineNoticeLevel::Warning,
                content: talos_agent_api::SystemNoticeContent::Text(
                    "Usage is delayed.".to_string(),
                ),
            },
        },
        None,
    )
    .await;
    let progress = store
        .project_test_events(TestExecutionEvents::new(vec![AgentEvent {
            identity,
            sequence: commit.events.last().unwrap().event.sequence + 1,
            occurred_at: 12,
            payload: AgentEventPayload::MetricsUpdated(Default::default()),
        }]))
        .await
        .unwrap();
    let expected = vec![notice.event_seq, progress.events.last().unwrap().event_seq];
    events.publish_committed(progress.events);
    let mut received = Vec::new();
    for _ in 0..2 {
        let message = tokio::time::timeout(Duration::from_secs(2), subscription.events.recv())
            .await
            .unwrap()
            .unwrap();
        let TimelineSubscriptionMessage::Event(event) = message else {
            panic!("expected durable fact");
        };
        received.push(event.event_seq);
    }
    assert_eq!(received, expected);
}

#[tokio::test]
async fn replay_returns_canonical_events_and_an_active_turn_projection() {
    let (store, _events, subscriptions) = fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let admission = admit_empty_user_turn(&store, &identity, "message-1").await;

    let recovered = subscriptions
        .recover_timeline("session-1", None, 10)
        .await
        .expect("Timeline should recover");

    assert_eq!(recovered.replay.events.len(), admission.events.len());
    assert_eq!(
        recovered.replay.cursor_status,
        TimelineCursorStatus::FromBeginning
    );
    let active = recovered
        .active_turn
        .expect("admitted Turn should remain active");
    assert_eq!(active.identity, identity);
    assert_eq!(
        active.last_event_id,
        TimelineEventId::from_seq(admission.events.last().unwrap().event_seq).to_string()
    );
}

#[tokio::test]
async fn recovery_exposes_the_next_cursor_until_the_captured_high_water_mark() {
    let (store, _events, subscriptions) = fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let admission = admit_empty_user_turn(&store, &identity, "message-1").await;

    let first = subscriptions
        .recover_timeline("session-1", None, 1)
        .await
        .expect("first Timeline page should recover");
    let first_cursor = first
        .replay
        .next_cursor
        .clone()
        .expect("truncated recovery should expose its next cursor");
    assert_eq!(first.replay.events.len(), 1);
    assert_eq!(
        first.replay.high_water_mark_event_id,
        admission
            .events
            .last()
            .map(|event| TimelineEventId::from_seq(event.event_seq).to_string())
    );
    assert_ne!(
        first.replay.high_water_mark_event_id.as_deref(),
        Some(first_cursor.as_str())
    );

    let second = subscriptions
        .recover_timeline("session-1", Some(&TimelineEventId::from(first_cursor)), 10)
        .await
        .expect("remaining Timeline page should recover");
    assert_eq!(second.replay.events.len(), admission.events.len() - 1);
    assert_eq!(second.replay.next_cursor, None);
    assert_eq!(
        second.replay.events.last().map(|event| &event.event_id),
        second.replay.high_water_mark_event_id.as_ref()
    );
}

#[tokio::test]
async fn subscription_drains_sparse_turn_pages_before_live_handoff() {
    let (store, events, subscriptions) = fixture().await;
    let first_identity = AgentTurnRef::new("session-1", "turn-1");
    let first_admission = admit_empty_user_turn(&store, &first_identity, "message-1").await;
    finish(&store, &first_identity, first_admission, 11).await;

    let second_identity = AgentTurnRef::new("session-1", "turn-2");
    let second_admission = admit_empty_user_turn(&store, &second_identity, "message-1").await;
    let mut subscription = subscriptions
        .subscribe(TimelineSubscribeCommand {
            session_id: "session-1".to_string(),
            turn_id: Some("turn-2".to_string()),
            after_event_id: None,
            replay_limit: 1,
            close_when_idle: false,
            close_on_terminal: false,
        })
        .await
        .expect("filtered Timeline subscription should open");

    for expected in &second_admission.events {
        let message = tokio::time::timeout(Duration::from_secs(1), subscription.events.recv())
            .await
            .expect("filtered replay should not stall")
            .expect("filtered replay stream should remain open");
        let TimelineSubscriptionMessage::Event(actual) = message else {
            panic!("filtered replay should contain only Timeline events");
        };
        assert_eq!(
            actual.event_id,
            TimelineEventId::from_seq(expected.event_seq).to_string()
        );
        assert_eq!(
            actual.event.agent_event().unwrap().identity,
            second_identity
        );
    }

    let terminal = finish(&store, &second_identity, second_admission, 12).await;
    let terminal_id = terminal.event_seq;
    events.publish_committed([terminal]);

    let message = tokio::time::timeout(Duration::from_secs(1), subscription.events.recv())
        .await
        .expect("live handoff should not stall")
        .expect("live Timeline stream should remain open");
    assert!(matches!(
        message,
        TimelineSubscriptionMessage::Event(event)
            if event.event_seq == terminal_id
                && event.event.agent_event().unwrap().identity == second_identity
                && matches!(event.event.agent_event().unwrap().payload, AgentEventPayload::TurnCompleted(_))
    ));
}

#[tokio::test]
async fn subscription_after_high_water_receives_one_terminal_then_closes() {
    let (store, events, subscriptions) = fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let admission = admit_empty_user_turn(&store, &identity, "message-1").await;
    let cursor = subscriptions
        .latest_event_id("session-1")
        .await
        .expect("latest event should load");
    let mut subscription = subscriptions
        .subscribe(TimelineSubscribeCommand {
            session_id: "session-1".to_string(),
            turn_id: Some("turn-1".to_string()),
            after_event_id: cursor,
            replay_limit: 10,
            close_when_idle: false,
            close_on_terminal: true,
        })
        .await
        .expect("subscription should open");
    let terminal = finish(&store, &identity, admission, 11).await;
    events.publish_committed([terminal]);

    let event = subscription
        .events
        .recv()
        .await
        .expect("terminal event should arrive");
    assert!(matches!(
        event,
        TimelineSubscriptionMessage::Event(event)
            if matches!(event.event.agent_event().unwrap().payload, AgentEventPayload::TurnCompleted(_))
    ));
    let closed = subscription
        .events
        .recv()
        .await
        .expect("terminal event should close the subscription");
    assert!(matches!(
        closed,
        TimelineSubscriptionMessage::Closed(closed)
            if closed.reason == TimelineSubscriptionCloseReason::Completed
    ));
}

#[tokio::test]
async fn completion_between_subscription_reads_delivers_terminal_before_idle_close() {
    let (store, events, subscriptions) = fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let admission = admit_empty_user_turn(&store, &identity, "message-1").await;
    // Pause after the actual active snapshot, before the high-water read.
    let pause = events.probe.pause_terminal_reads(1);
    let mut subscribing = std::pin::pin!(subscriptions.subscribe(TimelineSubscribeCommand {
        session_id: identity.session_id.clone(),
        turn_id: Some(identity.turn_id.clone()),
        after_event_id: None,
        replay_limit: 10,
        close_when_idle: true,
        close_on_terminal: true,
    }));
    tokio::select! {
        _ = pause.reached.notified() => {},
        _ = &mut subscribing => panic!("subscription must pause before its second read"),
        _ = tokio::time::sleep(Duration::from_secs(2)) => panic!("subscription did not read active state"),
    }
    let terminal = finish(&store, &identity, admission, 11).await;
    let terminal_seq = terminal.event_seq;
    events.publish_committed([terminal]);
    pause.proceed.notify_one();

    let mut subscription = subscribing.await.unwrap();
    let mut terminal_count = 0;
    loop {
        let message = tokio::time::timeout(Duration::from_secs(2), subscription.events.recv())
            .await
            .expect("subscription should deliver terminal and close")
            .expect("subscription should explicitly close");
        match message {
            TimelineSubscriptionMessage::Event(event) => {
                if event.event_seq == terminal_seq {
                    terminal_count += 1;
                }
            }
            TimelineSubscriptionMessage::Closed(closed) => {
                assert_eq!(closed.reason, TimelineSubscriptionCloseReason::Completed);
                assert_eq!(terminal_count, 1);
                assert!(subscription.events.recv().await.is_none());
                break;
            }
            _ => panic!("expected only canonical facts and terminal closure"),
        }
    }
}

#[tokio::test]
async fn idle_subscription_closes_without_fabricating_a_terminal_event() {
    let (_store, _events, subscriptions) = fixture().await;
    let mut subscription = subscriptions
        .subscribe(TimelineSubscribeCommand {
            session_id: "session-1".to_string(),
            turn_id: None,
            after_event_id: None,
            replay_limit: 10,
            close_when_idle: true,
            close_on_terminal: true,
        })
        .await
        .expect("idle subscription should open");

    let message = subscription
        .events
        .recv()
        .await
        .expect("idle subscription should close explicitly");
    assert!(matches!(
        message,
        TimelineSubscriptionMessage::Closed(closed)
            if closed.reason == TimelineSubscriptionCloseReason::Completed
    ));
}

#[tokio::test]
async fn dropping_an_idle_subscription_releases_its_producer_without_another_event() {
    let (_store, events, subscriptions) = fixture().await;
    let subscription = subscriptions
        .subscribe(TimelineSubscribeCommand {
            session_id: "idle-session".into(),
            turn_id: None,
            after_event_id: None,
            replay_limit: 50,
            close_when_idle: false,
            close_on_terminal: false,
        })
        .await
        .unwrap();
    assert_eq!(events.active_tx.receiver_count(), 1);
    drop(subscription);
    tokio::time::timeout(Duration::from_secs(1), async {
        while events.active_tx.receiver_count() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("unsubscribing must release an idle producer without publishing an event");
    assert_eq!(Arc::strong_count(&events), 2);
}

#[tokio::test]
async fn automation_invalidation_is_session_scoped_and_does_not_consume_an_event_offset() {
    let (store, events, subscriptions) = fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let commit = admit_empty_user_turn(&store, &identity, "message-1").await;
    let (queue_tx, _) = tokio::sync::broadcast::channel(8);
    let (automation_tx, _) = tokio::sync::broadcast::channel(8);
    let mut subscription = subscriptions
        .subscribe_with_changes(
            TimelineSubscribeCommand {
                session_id: "session-1".into(),
                turn_id: None,
                after_event_id: Some(TimelineEventId::from_seq(
                    commit.events.last().unwrap().event_seq,
                )),
                replay_limit: 10,
                close_when_idle: false,
                close_on_terminal: false,
            },
            queue_tx.subscribe(),
            Some(automation_tx.subscribe()),
        )
        .await
        .unwrap();
    automation_tx
        .send(talos_types::AutomationChangedNotification {
            session_id: "other-session".into(),
        })
        .unwrap();
    automation_tx
        .send(talos_types::AutomationChangedNotification {
            session_id: "session-1".into(),
        })
        .unwrap();
    let change = tokio::time::timeout(Duration::from_secs(1), subscription.events.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(change, TimelineSubscriptionMessage::AutomationChanged(change) if change.session_id=="session-1")
    );
    let terminal = finish(&store, &identity, commit, 12).await;
    let next_seq = terminal.event_seq;
    events.publish_committed([terminal]);
    let next = tokio::time::timeout(Duration::from_secs(1), subscription.events.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(next, TimelineSubscriptionMessage::Event(event) if event.event_seq==next_seq));
    drop(queue_tx);
}

async fn publish_cleanup_blocker(
    store: &SqliteSessionStore,
    events: &TimelineEventService,
    identity: &AgentTurnRef,
) -> talos_agent_api::TimelineEvent {
    crate::test_support::publish_test_notice(
        store,
        events,
        talos_agent_api::TimelineSystemNotice {
            identity: identity.clone(),
            occurred_at: 11,
            notice: talos_agent_api::AgentSystemNotice {
                level: talos_types::TalosTimelineNoticeLevel::Warning,
                content: talos_agent_api::SystemNoticeContent::Error(
                    talos_error::TalosError::new(
                        talos_error::ErrorCode::RunCleanupUnconfirmed,
                        "Execution cleanup remains unconfirmed.",
                    )
                    .to_api_error(),
                ),
            },
        },
        None,
    )
    .await
}

#[tokio::test]
async fn cleanup_blocker_interrupts_only_the_target_turn_observation() {
    let (store, events, subscriptions) = fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let admission = admit_empty_user_turn(&store, &identity, "message-1").await;
    let cursor = TimelineEventId::from_seq(admission.events.last().unwrap().event_seq);
    let command = TimelineSubscribeCommand {
        session_id: identity.session_id.clone(),
        turn_id: Some(identity.turn_id.clone()),
        after_event_id: Some(cursor),
        replay_limit: 1,
        close_when_idle: false,
        close_on_terminal: true,
    };
    let mut finite = subscriptions.subscribe(command.clone()).await.unwrap();
    let mut session = subscriptions
        .subscribe(TimelineSubscribeCommand {
            turn_id: None,
            close_on_terminal: false,
            ..command.clone()
        })
        .await
        .unwrap();
    let notice = publish_cleanup_blocker(&store, &events, &identity).await;
    for stream in [&mut finite, &mut session] {
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(2), stream.events.recv()).await.unwrap(),
            Some(TimelineSubscriptionMessage::Event(event)) if event.event_id == notice.event_id
        ));
    }
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), finite.events.recv()).await.unwrap(),
        Some(TimelineSubscriptionMessage::Closed(closed))
            if closed.reason == TimelineSubscriptionCloseReason::Interrupted
    ));
    assert_eq!(
        events
            .display_active_turn(&identity.session_id)
            .await
            .unwrap()
            .unwrap()
            .identity,
        identity
    );
    let expired = subscriptions
        .subscribe(TimelineSubscribeCommand {
            after_event_id: Some(TimelineEventId::from_seq(notice.event_seq + 100)),
            ..command.clone()
        })
        .await;
    assert!(
        matches!(expired, Err(error) if error.is_code(talos_error::ErrorCode::EventCursorExpired))
    );

    let mut resumed = subscriptions
        .subscribe(TimelineSubscribeCommand {
            after_event_id: Some(TimelineEventId::from(notice.event_id)),
            ..command
        })
        .await
        .unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), resumed.events.recv()).await.unwrap(),
        Some(TimelineSubscriptionMessage::Closed(closed))
            if closed.reason == TimelineSubscriptionCloseReason::Interrupted
                && closed.error.as_ref().is_some_and(|error| error.code == talos_error::ErrorCode::RunCleanupUnconfirmed)
    ));

    let settled = finish(&store, &identity, admission, 12).await;
    events.publish_committed(vec![settled]);
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), session.events.recv()).await.unwrap(),
        Some(TimelineSubscriptionMessage::Event(event)) if event.event.agent_event().is_some_and(|agent| agent.payload.is_terminal())
    ));
}

#[tokio::test]
async fn cleanup_blocker_replay_preserves_a_later_terminal_fact() {
    let (store, events, subscriptions) = fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let admission = admit_empty_user_turn(&store, &identity, "message-1").await;
    let warning = publish_cleanup_blocker(&store, &events, &identity).await;
    let terminal = finish(&store, &identity, admission, 12).await;
    let terminal_id = TimelineEventId::from_seq(terminal.event_seq).to_string();
    let mut stream = subscriptions
        .subscribe(TimelineSubscribeCommand {
            session_id: identity.session_id.clone(),
            turn_id: Some(identity.turn_id),
            after_event_id: Some(TimelineEventId::from_seq(warning.event_seq - 1)),
            replay_limit: 1,
            close_when_idle: false,
            close_on_terminal: true,
        })
        .await
        .unwrap();
    let mut saw_terminal = false;
    loop {
        match tokio::time::timeout(Duration::from_secs(2), stream.events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            TimelineSubscriptionMessage::Event(event) => {
                saw_terminal |= event.event_id == terminal_id
            }
            TimelineSubscriptionMessage::Closed(closed) => {
                assert_eq!(closed.reason, TimelineSubscriptionCloseReason::Completed);
                break;
            }
            _ => {}
        }
    }
    assert!(saw_terminal);
}

#[tokio::test]
async fn finite_replay_closes_after_an_already_consumed_terminal_even_with_another_turn_active() {
    let (store, _, subscriptions) = fixture().await;
    let first = AgentTurnRef::new("session-1", "turn-1");
    let admission = admit_empty_user_turn(&store, &first, "message-1").await;
    let terminal = finish(&store, &first, admission, 12).await;
    let next = AgentTurnRef::new("session-1", "turn-2");
    admit_empty_user_turn(&store, &next, "message-2").await;

    let mut stream = subscriptions
        .subscribe(TimelineSubscribeCommand {
            session_id: first.session_id,
            turn_id: Some(first.turn_id),
            after_event_id: Some(TimelineEventId::from_seq(terminal.event_seq)),
            replay_limit: 1,
            close_when_idle: true,
            close_on_terminal: true,
        })
        .await
        .unwrap();

    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), stream.events.recv()).await.unwrap(),
        Some(TimelineSubscriptionMessage::Closed(closed))
            if closed.reason == TimelineSubscriptionCloseReason::Completed
    ));
}

#[tokio::test]
async fn lagged_subscriber_closes_and_recovers_in_committed_cursor_order() {
    let (store, events, subscriptions) = fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let admission = admit_empty_user_turn(&store, &identity, "message-1").await;
    let mut seq = admission.events.last().unwrap().event.sequence;
    let start_cursor = TimelineEventId::from_seq(admission.events.last().unwrap().event_seq);

    let mut subscription = subscriptions
        .subscribe(TimelineSubscribeCommand {
            session_id: "session-1".into(),
            turn_id: None,
            after_event_id: Some(start_cursor.clone()),
            replay_limit: 16,
            close_when_idle: false,
            close_on_terminal: false,
        })
        .await
        .unwrap();

    // Overflow the 1,024-capacity broadcast channel without draining `subscription.events`.
    let batch = (0..1_100)
        .map(|index| {
            seq += 1;
            AgentEvent {
                identity: identity.clone(),
                sequence: seq,
                occurred_at: 20 + index,
                payload: AgentEventPayload::MetricsUpdated(Default::default()),
            }
        })
        .collect();
    let committed = store
        .project_test_events(TestExecutionEvents::new(batch))
        .await
        .unwrap();
    let mut expected_seqs = Vec::with_capacity(committed.events.len());
    for event in committed.events {
        expected_seqs.push(event.event_seq);
        events.publish_committed(vec![event]);
    }

    let mut closed_lagged = false;
    let mut last_seen = start_cursor.to_string();
    let mut received = Vec::new();
    while let Some(message) =
        tokio::time::timeout(Duration::from_secs(2), subscription.events.recv())
            .await
            .unwrap()
    {
        match message {
            TimelineSubscriptionMessage::Event(event) => {
                last_seen = event.event_id.clone();
                received.push(event.event_seq);
            }
            TimelineSubscriptionMessage::Closed(closed) => {
                assert_eq!(closed.reason, TimelineSubscriptionCloseReason::Lagged);
                closed_lagged = true;
                break;
            }
            _ => {}
        }
    }
    assert!(closed_lagged, "slow subscriber must receive Lagged close");

    let mut cursor = Some(TimelineEventId::from(last_seen));
    loop {
        let recovered = subscriptions
            .recover_timeline("session-1", cursor.as_ref(), 128)
            .await
            .unwrap();
        for event in &recovered.replay.events {
            received.push(event.event_seq);
        }
        match recovered.replay.next_cursor {
            Some(next) => cursor = Some(TimelineEventId::from(next)),
            None => break,
        }
    }
    assert_eq!(received, expected_seqs);
}

#[tokio::test]
async fn shared_automation_changes_deduplicate_broadcasts_and_distinguish_recreated_bindings() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("execution.sqlite");
    let store = Arc::new(
        talos_store::SqliteExecutionStore::open(&path)
            .await
            .unwrap(),
    );
    let pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new()
            .filename(path)
            .foreign_keys(true),
    )
    .await
    .unwrap();
    let stopped = tokio_util::sync::CancellationToken::new();
    let mut observer = super::SharedAutomationChanges::new(store.clone(), "s", stopped.clone())
        .await
        .unwrap();
    let seed = "INSERT INTO automation_sessions(session_id,owner,context_json,coordinator_id)
                 VALUES ('s','user','{}','peer');
             INSERT INTO automation_definitions(id,session_id,kind,body)
                 VALUES ('g','s','goal',json_object('id','g','sessionId','s','status','active','createdAt',123));";
    sqlx::raw_sql(seed).execute(&pool).await.unwrap();
    assert!(observer.observe(true).await.unwrap());
    assert!(!observer.observe(false).await.unwrap());
    // A peer can delete and recreate an identical definition between ticks.
    sqlx::query("DELETE FROM automation_sessions WHERE session_id='s'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql(seed).execute(&pool).await.unwrap();
    assert!(observer.observe(false).await.unwrap());
    assert!(!observer.observe(true).await.unwrap());
    sqlx::query("DELETE FROM automation_definitions WHERE session_id='s'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(observer.observe(false).await.unwrap());
    assert!(!observer.observe(false).await.unwrap());
    stopped.cancel();
    assert!(observer
        .observe(true)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(
        matches!(super::SharedAutomationChanges::new(store,"s",stopped).await,Err(error) if error.is_code(talos_error::ErrorCode::ServiceUnavailable))
    );
}

#[tokio::test]
async fn idle_subscription_closes_when_the_execution_host_stops() {
    let (_store, events, subscriptions) = fixture().await;
    let mut stream = subscriptions
        .subscribe(TimelineSubscribeCommand {
            session_id: "session-1".into(),
            turn_id: None,
            after_event_id: None,
            replay_limit: 1,
            close_when_idle: false,
            close_on_terminal: false,
        })
        .await
        .unwrap();
    events.stopped.cancel();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2),stream.events.recv()).await.unwrap(),
        Some(TimelineSubscriptionMessage::Closed(closed)) if closed.reason==TimelineSubscriptionCloseReason::ServerShutdown
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_before_initial_turn_observation_is_not_lag() {
    let (store, events, subscriptions) = fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let admission = admit_empty_user_turn(&store, &identity, "message-1").await;
    let mut stream = subscriptions
        .subscribe(TimelineSubscribeCommand {
            session_id: identity.session_id,
            turn_id: Some(identity.turn_id),
            after_event_id: Some(TimelineEventId::from_seq(
                admission.events.last().unwrap().event_seq,
            )),
            replay_limit: 1,
            close_when_idle: false,
            close_on_terminal: true,
        })
        .await
        .unwrap();
    // The producer cannot run until this task yields. Its first read checks the live Turn.
    events.stopped.cancel();
    let Some(TimelineSubscriptionMessage::Closed(closed)) = stream.events.recv().await else {
        panic!("expected a closed subscription");
    };
    assert_eq!(
        closed.reason,
        TimelineSubscriptionCloseReason::ServerShutdown
    );
    assert!(stream.events.recv().await.is_none());
}

#[tokio::test]
async fn primary_subscription_between_execution_and_public_settlement_waits_for_outcome() {
    use talos_agent_api::{
        AgentTurnStarted, PrimaryTurnOutcomeKind, PrimaryTurnOutcomeNotice, TimelineSystemNotice,
    };
    use talos_store::test_fixtures::{checkpoint, event, pool, run_command, session};
    let (store, events, subscriptions) = fixture().await;
    let journal = events.journal().await.unwrap();
    sqlx::query("INSERT INTO agents(agent_id,user_id,conversation_session_id) VALUES('g1','alice','session')")
        .execute(pool(&journal)).await.unwrap();
    let scope = agent_protocol::AgentSessionContext {
        session_kind: talos_types::SessionKind::Primary,
        bound_agent_id: Some("g1".into()),
        ..session()
    };
    let input = agent_protocol::completed_agent_user_input(
        "turn",
        "message",
        talos_types::AgentUserInput {
            content: vec![talos_types::AgentUserContent::Text {
                text: "question".into(),
            }],
        },
        1,
    )
    .unwrap();
    journal
        .admit(
            &scope,
            &run_command(&scope, None, input.clone()),
            vec![
                event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {})),
                event(2, AgentEventPayload::MessageCompleted(input)),
            ],
            &checkpoint(2),
        )
        .await
        .unwrap();
    journal
        .append(
            &scope,
            vec![event(
                3,
                AgentEventPayload::TurnFailed(talos_agent_api::AgentTurnFailed {
                    error: talos_error::TalosError::authorization_denied().to_api_error(),
                    retryable: false,
                }),
            )],
            &checkpoint(3),
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
    let subscriptions = subscriptions.for_session(scope);
    let command = TimelineSubscribeCommand {
        session_id: "session".into(),
        turn_id: Some("turn".into()),
        after_event_id: None,
        replay_limit: 1,
        close_when_idle: true,
        close_on_terminal: true,
    };
    let other = subscriptions
        .subscribe(TimelineSubscribeCommand {
            turn_id: Some("other".into()),
            ..command.clone()
        })
        .await
        .unwrap();
    assert!(!other.has_live_turn);
    let mut sub = subscriptions.subscribe(command.clone()).await.unwrap();
    assert!(sub.has_live_turn);
    let offset: i64 = sqlx::query_scalar(
        "SELECT event_offset FROM execution_events WHERE session_id='session' AND sequence=3",
    )
    .fetch_one(pool(&journal))
    .await
    .unwrap();
    let outcome = crate::test_support::publish_test_notice(
        &store,
        subscriptions.event_service(),
        TimelineSystemNotice::primary_outcome(
            AgentTurnRef::new("session", "turn"),
            2,
            PrimaryTurnOutcomeNotice {
                kind: PrimaryTurnOutcomeKind::Failed,
                request_id: Some("turn".into()),
                agent_ids: vec![],
                file_ids: None,
                text: None,
                error: None,
            },
        ),
        Some(format!("settled:{offset}")),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(2), async {
        assert!(matches!(sub.events.recv().await, Some(TimelineSubscriptionMessage::Event(e)) if !e.event.is_terminal()));
        assert!(matches!(sub.events.recv().await, Some(TimelineSubscriptionMessage::Event(e)) if *e == outcome));
        assert!(matches!(sub.events.recv().await, Some(TimelineSubscriptionMessage::Closed(c)) if c.reason == TimelineSubscriptionCloseReason::Completed));
    }).await.unwrap();
    assert!(
        !subscriptions
            .subscribe(command)
            .await
            .unwrap()
            .has_live_turn
    );
}
