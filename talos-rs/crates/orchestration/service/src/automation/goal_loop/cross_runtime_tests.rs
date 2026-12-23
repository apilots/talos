use super::*;

struct ConcurrentSkills(tokio::sync::Barrier);

impl AutomationSkillResolver for ConcurrentSkills {
    fn resolve<'a>(
        &'a self,
        session: &'a agent_protocol::AgentContext,
        mode: AutomationMode,
    ) -> futures_util::future::BoxFuture<'a, TalosResult<SkillSelector>> {
        Box::pin(async move {
            // Both owners have read the same deadline before either claims it.
            self.0.wait().await;
            TestSkills.resolve(session, mode).await
        })
    }
}

#[tokio::test]
async fn independent_runtime_queues_share_one_durable_deadline_claim() {
    let (service, store) = fixture().await;
    let db = store.automation_store();
    let now = chrono::Utc::now().timestamp();
    let task = due_loop("shared-deadline", Some(now - 1), now);
    db.create_loop(&task).await.unwrap();
    let skills = Arc::new(ConcurrentSkills(tokio::sync::Barrier::new(2)));
    let owner = |queue| service.automation_harness().sibling(queue, skills.clone());
    let first_queue = crate::SessionMessageQueueService::new(10).unwrap();
    let second_queue = crate::SessionMessageQueueService::new(10).unwrap();
    let first = owner(first_queue.clone());
    let second = owner(second_queue.clone());
    let (left, right) = tokio::join!(
        first.scan("alice", now, None),
        second.scan("alice", now, None)
    );
    left.unwrap();
    right.unwrap();
    let queued = first_queue.list("alice").unwrap().messages.len()
        + second_queue.list("alice").unwrap().messages.len();
    assert_eq!(queued, 1);
    assert_eq!(db.loop_task(&task.id).await.unwrap().next_due_at, None);
}

fn due_loop(id: &str, next_due_at: Option<i64>, now: i64) -> SessionLoop {
    let created_at = now - AUTOMATION_INITIAL_DELAY_SECONDS - 1;
    SessionLoop {
        next_due_at,
        created_at,
        updated_at: created_at,
        ..task(id, LoopSchedule::FixedInterval { minutes: 2 })
    }
}

#[tokio::test]
async fn scan_scope_limits_due_loop_dispatch_to_the_selected_session() {
    let (service, store) = fixture().await;
    let db = store.automation_store();
    let now = chrono::Utc::now().timestamp();
    let due = now - 1;
    db.create_loop(&due_loop("owned", Some(due), now))
        .await
        .unwrap();
    let locks = tempfile::tempdir().unwrap();
    let owner =
        talos_run_control::SessionOwner::new(locks.path(), talos_error::SessionOwnerKind::Cli);
    let harness = service.automation_harness().with_session_owner(owner);
    for scope in [
        agent_protocol::SessionScanScope::Disabled,
        agent_protocol::SessionScanScope::Selected,
    ] {
        service.automation_harness().scope(scope);
        harness.scan_all(now).await.unwrap();
        assert_eq!(db.loop_task("owned").await.unwrap().next_due_at, Some(due));
    }
    service.automation_harness().select("bob");
    harness.scan_all(now).await.unwrap();
    assert_eq!(db.loop_task("owned").await.unwrap().next_due_at, Some(due));
    service.automation_harness().select("alice");
    harness.scan_all(now).await.unwrap();
    assert_eq!(db.loop_task("owned").await.unwrap().next_due_at, None);
}

#[tokio::test]
async fn a_turn_scan_skips_a_due_loop_held_by_another_process() {
    let (service, store) = fixture().await;
    let db = store.automation_store();
    let now = chrono::Utc::now().timestamp();
    let due = now - 1;
    db.create_loop(&due_loop("held", Some(due), now))
        .await
        .unwrap();
    let locks = tempfile::tempdir().unwrap();
    let holder =
        talos_run_control::SessionOwner::new(locks.path(), talos_error::SessionOwnerKind::Exec);
    let _turn = holder.pin("alice").unwrap();
    let harness =
        service
            .automation_harness()
            .with_session_owner(talos_run_control::SessionOwner::new(
                locks.path(),
                talos_error::SessionOwnerKind::Server,
            ));
    harness.scan_all(now).await.unwrap();
    assert_eq!(db.loop_task("held").await.unwrap().next_due_at, Some(due));
}

#[tokio::test]
async fn a_held_stuck_loop_is_rescheduled_without_replaying() {
    let (service, store) = fixture().await;
    let db = store.automation_store();
    let now = chrono::Utc::now().timestamp();
    db.create_loop(&due_loop("stuck", None, now)).await.unwrap();
    let locks = tempfile::tempdir().unwrap();
    let owner =
        talos_run_control::SessionOwner::new(locks.path(), talos_error::SessionOwnerKind::Server);
    let admission = owner.pin("alice").unwrap();
    let harness = service.automation_harness().with_session_owner(owner);
    harness.scan_all(now).await.unwrap();
    assert_eq!(db.loop_task("stuck").await.unwrap().next_due_at, None);
    drop(admission);
    harness.scan_all(now).await.unwrap();
    assert_eq!(
        db.loop_task("stuck").await.unwrap().next_due_at,
        Some(now + 120)
    );
}

#[tokio::test]
async fn session_gates_release_idle_mutexes_after_last_guard() {
    let (service, _) = fixture().await;
    let automation = service.automation_harness();
    let first = automation.lock("alice").await;
    let weak = Arc::downgrade(tokio::sync::OwnedMutexGuard::mutex(&first));
    drop(first);
    let second = automation.lock("bob").await;
    assert_eq!(weak.strong_count(), 0);
    drop(second);
}
