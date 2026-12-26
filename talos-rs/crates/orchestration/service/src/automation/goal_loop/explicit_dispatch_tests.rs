use super::*;
use talos_error::ErrorCode;

async fn cancel_user_turn(service: &TalosService, store: &AutomationStore) -> String {
    let identity = AgentTurnRef::new("alice", format!("cancelled-{}", uuid::Uuid::new_v4()));
    let message_id = format!("input-{}", identity.turn_id);
    let input = crate::turns::completed_agent_user_input(
        &identity.turn_id,
        &message_id,
        crate::test_support::test_user_input("Ordinary User work"),
        chrono::Utc::now().timestamp(),
    )
    .unwrap();
    let mut events =
        crate::test_support::canonical_user_admission(identity.clone(), input, 1, true);
    events.push(CanonicalAgentEvent {
        identity,
        sequence: events.last().unwrap().sequence + 1,
        occurred_at: chrono::Utc::now().timestamp(),
        payload: CanonicalAgentEventPayload::TurnFailed(talos_agent_api::AgentTurnFailed {
            error: TalosError::new(ErrorCode::Cancelled, "User cancelled the Turn").to_api_error(),
            retryable: false,
        }),
    });
    crate::test_support::runtime::seed_execution_events(
        service.turns(),
        store,
        &store.journal,
        events,
        None,
    )
    .await;
    service
        .turns
        .reconcile_execution_events("alice")
        .await
        .unwrap();
    message_id
}

#[tokio::test]
async fn explicit_goal_and_loop_retries_use_saved_settings_and_replay_once() {
    for mode in [AutomationMode::Goal, AutomationMode::Loop] {
        let (service, store) = fixture().await;
        let retry_of_message_id = cancel_user_turn(&service, &store).await;
        let request = RetryTurnRequest {
            session_id: "alice".into(),
            input: service
                .automation_harness()
                .skill_input("alice", mode, "Check CI".into())
                .await
                .unwrap(),
            client_message_id: "retry-once".into(),
            retry_of_message_id,
        };
        let actor = Actor::regular("alice");
        let first = service.retry_turn(&actor, request.clone()).await.unwrap();
        assert_eq!(first.status, TurnCommandStatus::Accepted);
        let denied = service
            .retry_turn(&Actor::regular("bob"), request.clone())
            .await
            .unwrap_err();
        assert!(denied.is_code(ErrorCode::ResourceNotFound));
        let replay = service.retry_turn(&actor, request).await.unwrap();
        assert_eq!(first.request_id, replay.request_id);
        assert_eq!(first.turn_id, replay.turn_id);
        assert_eq!(first.message_id, replay.message_id);
        assert_eq!(store.active_turn().await.unwrap().turn_id, first.turn_id);
    }
}

async fn make_due(store: &AutomationStore, result: &AutomationControlResult) -> i64 {
    let deadline = chrono::Utc::now().timestamp();
    let db = store.automation_store();
    if let Some(goal) = result.snapshot.goal.as_ref() {
        let mut due = goal.clone();
        due.created_at = deadline - AUTOMATION_INITIAL_DELAY_SECONDS;
        db.replace_goal(goal, &due).await.unwrap();
    } else {
        let task = &result.snapshot.loops[0];
        let mut due = task.clone();
        due.created_at = deadline - AUTOMATION_INITIAL_DELAY_SECONDS;
        due.next_due_at = Some(deadline);
        db.replace_loop(task, &due).await.unwrap();
    }
    deadline
}

#[tokio::test]
async fn direct_creation_after_old_cancel_starts_only_its_due_work() {
    for action in [
        AutomationAction::Goal {
            action: GoalAction::Create {
                objective: "Finish tests".into(),
                token_budget: None,
            },
        },
        AutomationAction::Loop {
            action: LoopAction::Create {
                prompt: "Check CI".into(),
                schedule: LoopSchedule::ModelDecided {},
            },
        },
    ] {
        let (service, store) = fixture().await;
        cancel_user_turn(&service, &store).await;
        let result = execute_as_alice(&service, action).await;
        assert!(store.active_turn().await.is_none());
        let deadline = make_due(&store, &result).await;
        service
            .automation_harness()
            .scan_all(deadline)
            .await
            .unwrap();
        let active = store.active_turn().await.unwrap();
        let origin = store
            .automation_store()
            .origin(&active)
            .await
            .unwrap()
            .unwrap();
        match (result.created_object.unwrap(), origin) {
            (
                AutomationObjectRef::Goal { goal_id },
                AutomationTurnOrigin::Goal {
                    goal_id: actual, ..
                },
            ) => assert_eq!(actual, goal_id),
            (
                AutomationObjectRef::Loop { loop_id },
                AutomationTurnOrigin::Loop {
                    loop_id: actual, ..
                },
            ) => assert_eq!(actual, loop_id),
            pair => panic!("Unexpected admitted work: {pair:?}"),
        }
    }
}

#[tokio::test]
async fn deferred_creation_does_not_resume_user_queue_or_override_a_new_cancel() {
    let skills = Arc::new(DispatchSkills::default());
    let (service, store) = fixture_with_skills(|_| skills.clone()).await;
    cancel_user_turn(&service, &store).await;
    let result = execute_as_alice(
        &service,
        AutomationAction::Loop {
            action: LoopAction::Create {
                prompt: "Check CI".into(),
                schedule: LoopSchedule::ModelDecided {},
            },
        },
    )
    .await;
    let deadline = make_due(&store, &result).await;
    let queue = service
        .message_queue
        .add(
            "alice",
            crate::test_support::test_user_input("Wait for Play"),
        )
        .unwrap();
    let user_message = queue.messages[0].id.clone();
    service
        .automation_harness()
        .scan_all(deadline)
        .await
        .unwrap();
    assert!(store.active_turn().await.is_none());
    assert_eq!(
        service.message_queue.list("alice").unwrap().messages.len(),
        2
    );
    service
        .message_queue
        .delete("alice", &user_message)
        .unwrap();
    // The explicit permit passes the preliminary check. A newer User cancellation
    // while the remote Skill request is in flight must still win final admission.
    skills
        .block
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let dispatch = tokio::spawn({
        let service = service.clone();
        async move { service.automation_harness().dispatch("alice").await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), skills.entered.notified())
        .await
        .unwrap();
    cancel_user_turn(&service, &store).await;
    skills.release.notify_one();
    let error = dispatch.await.unwrap().unwrap_err();
    assert!(error.is_code(ErrorCode::Conflict));
    assert!(store.active_turn().await.is_none());
    assert_eq!(
        service.message_queue.list("alice").unwrap().messages.len(),
        1
    );
}

#[derive(Default)]
struct DispatchSkills {
    block: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
impl AutomationSkillResolver for DispatchSkills {
    fn resolve<'a>(
        &'a self,
        session: &'a agent_protocol::AgentContext,
        mode: AutomationMode,
    ) -> futures_util::future::BoxFuture<'a, TalosResult<SkillSelector>> {
        Box::pin(async move {
            if self.block.swap(false, std::sync::atomic::Ordering::SeqCst) {
                self.entered.notify_one();
                self.release.notified().await;
            }
            TestSkills.resolve(session, mode).await
        })
    }
}
