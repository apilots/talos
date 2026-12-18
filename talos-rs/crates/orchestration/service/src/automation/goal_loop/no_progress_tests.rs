use super::*;
use crate::test_support::{TestWorkerEvents, WorkerProjectionCommit};
use talos_agent_api::{
    AgentMessage, AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus,
    AgentMessageRole, AgentMessageStatus, AgentToolCall, AgentToolCallArguments,
};

async fn append_tool_call(
    store: &AutomationStore,
    identity: &AgentTurnRef,
    mut commit: WorkerProjectionCommit,
    name: &str,
) -> WorkerProjectionCommit {
    let message = AgentMessage {
        message_id: format!(
            "tool-message-{}",
            commit.active_turn.as_ref().unwrap().last_event_seq
        ),
        turn_id: identity.turn_id.clone(),
        role: AgentMessageRole::Agent,
        status: AgentMessageStatus::Completed,
        blocks: vec![AgentMessageBlock {
            block_id: "call-block".into(),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::ToolCall(AgentToolCall {
                call_id: if name == "automation" {
                    "call"
                } else {
                    "work-call"
                }
                .into(),
                name: name.into(),
                arguments: AgentToolCallArguments::Complete {
                    // Completed blocks and messages together exceed a replay page,
                    // while each individual event remains valid.
                    value: if name == "Read" {
                        serde_json::json!({"path":"x".repeat(agent_protocol::MAX_EXECUTION_PAGE_BYTES / 2)}).into()
                    } else {
                        serde_json::json!({}).into()
                    },
                },
                progress: vec![],
            }),
            started_at: 2,
            completed_at: Some(2),
        }],
        created_at: 2,
        completed_at: Some(2),
    };
    let sequence = commit.events.last().unwrap().event.sequence + 1;
    for event in
        crate::test_support::canonical_completed_message_events(identity.clone(), message, sequence)
    {
        commit = store
            .project_test_events(TestWorkerEvents::new(vec![event]))
            .await
            .unwrap();
    }
    commit
}
async fn caller(store: &AutomationStore, identity: &AgentTurnRef) -> AgentCaller {
    AgentCaller {
        session_id: identity.session_id.clone(),
        turn_id: identity.turn_id.clone(),
        agent_id: store
            .get_session_record(&identity.session_id)
            .await
            .unwrap()
            .unwrap()
            .agent_id,
    }
}
async fn settle_with_tools(
    service: &TalosService,
    store: &AutomationStore,
    identity: AgentTurnRef,
    commit: WorkerProjectionCommit,
    tool_calls: u32,
) {
    let event = normal_end(store, identity, commit).await;
    service
        .automation_worker()
        .settle(
            &event,
            Some(&AgentRunMetrics {
                tool_calls,
                ..Default::default()
            }),
        )
        .await
        .unwrap();
}
async fn active_goal_turn(
    service: &TalosService,
    store: &AutomationStore,
) -> (AgentTurnRef, WorkerProjectionCommit) {
    store
        .automation_store()
        .create_goal(&goal("g", "alice", GoalStatus::Active), None)
        .await
        .unwrap();
    admitted(
        service,
        store,
        Some(AutomationTurnOrigin::Goal {
            goal_id: "g".into(),
            objective_revision: 1,
        }),
        crate::test_support::test_user_input("Do Goal work"),
    )
    .await
}
#[tokio::test]
async fn control_only_goal_read_is_no_progress() {
    let (service, store) = fixture().await;
    let (identity, commit) = active_goal_turn(&service, &store).await;
    let commit = append_tool_call(&store, &identity, commit, "automation").await;
    service
        .automation_worker()
        .model(AutomationModelRequest {
            caller: caller(&store, &identity).await,
            call_id: "call".into(),
            action: AutomationAction::Goal {
                action: GoalAction::Read {},
            },
        })
        .await
        .unwrap();
    settle_with_tools(&service, &store, identity, commit, 1).await;
    let result = store.automation_store().goal("g").await.unwrap();
    assert_eq!(result.status, GoalStatus::Paused);
    assert_eq!(result.pause_reason, Some(GoalPauseReason::NoProgress));
}
#[tokio::test]
async fn ordinary_work_tool_retains_goal_progress() {
    let (service, store) = fixture().await;
    let (identity, commit) = active_goal_turn(&service, &store).await;
    let commit = append_tool_call(&store, &identity, commit, "automation").await;
    let commit = append_tool_call(&store, &identity, commit, "Read").await;
    settle_with_tools(&service, &store, identity, commit, 2).await;
    assert_eq!(
        store.automation_store().goal("g").await.unwrap().status,
        GoalStatus::Active
    );
}
#[tokio::test]
async fn completion_declaration_wins_over_control_only_no_progress() {
    let (service, store) = fixture().await;
    let (identity, commit) = active_goal_turn(&service, &store).await;
    let commit = append_tool_call(&store, &identity, commit, "automation").await;
    service
        .automation_worker()
        .model(AutomationModelRequest {
            caller: caller(&store, &identity).await,
            call_id: "call".into(),
            action: AutomationAction::Goal {
                action: GoalAction::Complete {
                    goal_id: "g".into(),
                    objective_revision: 1,
                    evidence: "All checks passed".into(),
                },
            },
        })
        .await
        .unwrap();
    settle_with_tools(&service, &store, identity, commit, 1).await;
    let result = store.automation_store().goal("g").await.unwrap();
    assert_eq!(result.status, GoalStatus::Complete);
    assert_eq!(
        result.completion_evidence.as_deref(),
        Some("All checks passed")
    );
}

#[tokio::test]
async fn ending_goal_work_without_a_declaration_preserves_missing_evidence() {
    let (service, store) = fixture().await;
    let (identity, commit) = active_goal_turn(&service, &store).await;
    settle_with_tools(&service, &store, identity, commit, 0).await;

    let goal = store.automation_store().goal("g").await.unwrap();
    assert_eq!(goal.pause_reason, Some(GoalPauseReason::NoProgress));
    assert_eq!(goal.completion_evidence, None);
}

#[tokio::test]
async fn ending_a_model_decided_occurrence_without_a_decision_records_why_it_stopped() {
    let (service, store) = fixture().await;
    let db = store.automation_store();
    db.create_loop(&task("dynamic", LoopSchedule::ModelDecided {}))
        .await
        .unwrap();
    let (identity, commit) = admitted(
        &service,
        &store,
        Some(AutomationTurnOrigin::Loop {
            loop_id: "dynamic".into(),
            occurrence_id: "occurrence".into(),
            config_revision: 1,
        }),
        crate::test_support::test_user_input("Check the build"),
    )
    .await;
    settle_with_tools(&service, &store, identity, commit, 0).await;

    let task = db.loop_task("dynamic").await.unwrap();
    assert_eq!(task.stop_reason, Some(LoopStopReason::MissingDecision));
    assert_eq!(task.next_due_at, None);
}
