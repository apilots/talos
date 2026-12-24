use super::*;
use talos_agent_api::AgentEventPayload;

#[derive(Clone, Copy, Debug)]
enum ReadEntry {
    Subscribe,
    Recover,
}
const ENTRIES: [ReadEntry; 2] = [ReadEntry::Subscribe, ReadEntry::Recover];

async fn read_goal(service: &TalosService, entry: ReadEntry) -> talos_error::TalosResult<()> {
    let actor = Actor::regular("alice");
    match entry {
        ReadEntry::Subscribe => {
            let subscription = service
                .open_timeline_subscription(
                    &actor,
                    SubscribeTimelineRequest {
                        session_id: "alice".into(),
                        turn_id: None,
                        since_event_id: None,
                        replay_limit: Some(20),
                        close_when_idle: Some(false),
                        close_on_terminal: Some(false),
                    },
                )
                .await?;
            drop(subscription);
        }
        ReadEntry::Recover => {
            service
                .recover_timeline(
                    &actor,
                    RecoverTimelineRequest {
                        session_id: "alice".into(),
                        after_event_id: None,
                        replay_limit: Some(20),
                    },
                )
                .await?;
        }
    }
    Ok(())
}
async fn started_turns(store: &AutomationStore) -> usize {
    let Some(session) = store.journal.session_scope("alice").await.unwrap() else {
        return 0;
    };
    store
        .journal
        .read_events(agent_protocol::AgentSessionEventsParams {
            session,
            after_cursor: None,
            limit: 100,
        })
        .await
        .unwrap()
        .events
        .iter()
        .filter(|event| matches!(event.event.payload, AgentEventPayload::TurnStarted(_)))
        .count()
}

#[tokio::test]
async fn a_personal_view_selects_the_idle_goal_without_starting_it() {
    let (service, store) = fixture().await;
    let service = service.with_runtime_policy(talos_types::RuntimePolicy::PersonalDesktop);
    let locks = tempfile::tempdir().unwrap();
    let owner =
        talos_run_control::SessionOwner::new(locks.path(), talos_error::SessionOwnerKind::Desktop);
    let lease = owner.pin("alice").unwrap();
    let tui =
        talos_run_control::SessionOwner::new(locks.path(), talos_error::SessionOwnerKind::Tui);
    service.set_session_owner(tui.clone());
    service.set_session_scan_scope(agent_protocol::SessionScanScope::Selected);
    let harness = service.automation_harness().with_session_owner(tui);
    harness.scope(agent_protocol::SessionScanScope::Selected);
    let original = goal("g", "alice", GoalStatus::Active);
    let automation = store.automation_store();
    automation.create_goal(&original, None).await.unwrap();
    for entry in ENTRIES {
        read_goal(&service, entry).await.unwrap();
        harness
            .scan_all(chrono::Utc::now().timestamp())
            .await
            .unwrap();
        assert_eq!(started_turns(&store).await, 0);
        assert_eq!(automation.goal("g").await.unwrap(), original);
    }
    drop(lease);
    read_goal(&service, ReadEntry::Recover).await.unwrap();
    assert_eq!(started_turns(&store).await, 0);
    harness
        .scan_all(chrono::Utc::now().timestamp())
        .await
        .unwrap();
    service
        .turns
        .reconcile_execution_events("alice")
        .await
        .unwrap();
    assert_eq!(started_turns(&store).await, 1);
}

#[tokio::test]
async fn concurrent_reads_leave_idle_goal_to_one_execution_admission() {
    for entry in ENTRIES {
        let (service, store) = fixture().await;
        let db = store.automation_store();
        let definition = goal("g", "alice", GoalStatus::Active);
        let due = definition.created_at + AUTOMATION_INITIAL_DELAY_SECONDS;
        db.create_goal(&definition, None).await.unwrap();
        let harness = service.automation_harness();
        harness.scan_all(due - 1).await.unwrap();
        assert!(store.active_turn().await.is_none());
        // Two reconnect requests can observe the same idle boundary; original
        // admission still owns the single durable Turn.
        tokio::try_join!(read_goal(&service, entry), read_goal(&service, entry)).unwrap();
        assert!(store.active_turn().await.is_none());
        harness.scan_all(due).await.unwrap();
        let first = store
            .active_turn()
            .await
            .expect("known idle Goal should resume work");
        assert_eq!(
            store.automation_store().origin(&first).await.unwrap(),
            Some(AutomationTurnOrigin::Goal {
                goal_id: "g".into(),
                objective_revision: 1,
            })
        );
        harness.scan_all(due + 1).await.unwrap();
        assert_eq!(store.active_turn().await.unwrap(), first);
        for again in ENTRIES {
            read_goal(&service, again).await.unwrap();
            assert_eq!(store.active_turn().await.unwrap(), first);
        }
        assert_eq!(started_turns(&store).await, 1);
        let active = db.goal("g").await.unwrap();
        assert_eq!(active.status, GoalStatus::Active);
        assert_eq!(active.latest_turn_id, Some(first.turn_id));
    }
}
