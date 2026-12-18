//! User queue arrival during Skill resolution.
use super::*;

struct EnqueueUserSkills {
    queue: crate::SessionMessageQueueService,
}
impl AutomationSkillResolver for EnqueueUserSkills {
    fn resolve<'a>(
        &'a self,
        session: &'a agent_protocol::AgentContext,
        mode: AutomationMode,
    ) -> futures_util::future::BoxFuture<'a, TalosResult<SkillSelector>> {
        Box::pin(async move {
            // Reproduce User enqueue after the preliminary idle check but before
            // automatic admission, while the Worker Skill request is in flight.
            self.queue.add(
                &session.session.session_id,
                crate::test_support::test_user_input("New User work"),
            )?;
            Ok(SkillSelector::selection(
                mode.skill_name(),
                format!("/verified-system/{}/SKILL.md", mode.skill_name()),
            ))
        })
    }
}
async fn enqueue_during_resolution_fixture() -> (TalosService, Arc<AutomationStore>) {
    let (service, store, _) = fixture_with_skills(|service| {
        Arc::new(EnqueueUserSkills {
            queue: service.message_queue.clone(),
        })
    })
    .await;
    (service, store)
}
#[tokio::test]
async fn goal_continuation_does_not_jump_user_queued_during_skill_resolution() {
    let (service, store) = enqueue_during_resolution_fixture().await;
    let db = store.automation_store();
    db.create_goal(&goal("g", "alice", GoalStatus::Active), None)
        .await
        .unwrap();
    let session = store.get_session_record("alice").await.unwrap().unwrap();
    let error = service
        .automation_worker()
        .continue_goal(&session.id, false)
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::Conflict));
    assert!(store
        .get_agent_active_turn("alice")
        .await
        .unwrap()
        .is_none());
    assert_eq!(db.goal("g").await.unwrap().status, GoalStatus::Active);
    assert_eq!(
        service.message_queue.list("alice").unwrap().messages.len(),
        1
    );
    service.automation_worker().dispatch("alice").await.unwrap();
    let active = store.get_agent_active_turn("alice").await.unwrap().unwrap();
    assert_eq!(db.origin(&active.identity).await.unwrap(), None);
}
#[tokio::test]
async fn loop_reservation_yields_to_user_queued_during_skill_resolution() {
    let (service, store) = enqueue_during_resolution_fixture().await;
    let db = store.automation_store();
    db.create_loop(&task("l", LoopSchedule::ModelDecided {}))
        .await
        .unwrap();
    service
        .message_queue
        .add_loop(
            "alice",
            crate::test_support::test_user_input("Queued Loop"),
            "l".into(),
            "o".into(),
        )
        .unwrap();
    let error = service
        .automation_worker()
        .dispatch("alice")
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::Conflict));
    assert!(store
        .get_agent_active_turn("alice")
        .await
        .unwrap()
        .is_none());
    let queue = service.message_queue.list("alice").unwrap();
    assert_eq!(queue.messages.len(), 2);
    assert_eq!(queue.messages[0].source, QueuedMessageSource::User);
    assert_eq!(db.loop_task("l").await.unwrap().status, LoopStatus::Active);
    service.automation_worker().dispatch("alice").await.unwrap();
    let active = store.get_agent_active_turn("alice").await.unwrap().unwrap();
    assert_eq!(db.origin(&active.identity).await.unwrap(), None);
    assert_eq!(
        service.message_queue.list("alice").unwrap().messages.len(),
        1
    );
}
