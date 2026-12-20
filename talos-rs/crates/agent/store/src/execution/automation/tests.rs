use super::*;
use crate::execution::test_fixtures::{checkpoint, session};
use agent_protocol::{AgentExecutionCommand, AgentRunIntent, AgentRunParams};
use talos_agent_api::{AgentMessage, AgentMessageRole, AgentMessageStatus, AgentTurnStarted};
use talos_types::{LoopSchedule, ModelRef, ModelSelection};

const PEER: &str = "00000000-0000-0000-0000-000000000001";

struct Fixture {
    dir: tempfile::TempDir,
    automation: WorkerAutomationStore,
}
fn context() -> AgentContext {
    AgentContext {
        session: session(),
        tree_identity: SessionTreeIdentity::Primary,
        turn_id: "turn".into(),
        history_cursor: None,
        project_id: None,
        working_directory: None,
        environment: None,
        model: None,
        model_selection: ModelSelection::without_reasoning(ModelRef {
            provider: "test".into(),
            id: "model".into(),
        }),
        permission_mode: None,
    }
}
async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let history = WorkerExecutionStore::open(&dir.path().join("journal.sqlite"))
        .await
        .unwrap();
    let automation = WorkerAutomationStore::new(Arc::new(history));
    automation
        .register_session("owner", &context(), false, PEER)
        .await
        .unwrap();
    Fixture { dir, automation }
}
pub(in crate::execution) fn goal(id: &str) -> SessionGoal {
    SessionGoal {
        id: id.into(),
        session_id: "session".into(),
        objective: "Pass checks".into(),
        objective_revision: 1,
        status: GoalStatus::Active,
        pause_reason: None,
        reason: None,
        token_budget: Some(100),
        tokens_used: 0,
        latest_turn_id: None,
        completion_evidence: None,
        created_at: 1,
        updated_at: 1,
    }
}
pub(in crate::execution) fn task() -> SessionLoop {
    SessionLoop {
        id: "l".into(),
        session_id: "session".into(),
        prompt: "Check CI".into(),
        schedule: LoopSchedule::ModelDecided {},
        config_revision: 1,
        status: LoopStatus::Active,
        stop_reason: None,
        reason: None,
        next_due_at: None,
        latest_turn_id: None,
        created_at: 1,
        updated_at: 1,
    }
}
fn user_msg_event(seq: u64, occurred_at: i64, message_id: &str) -> AgentEvent {
    AgentEvent {
        identity: AgentTurnRef::new("session", "turn"),
        sequence: seq,
        occurred_at,
        payload: AgentEventPayload::MessageCompleted(AgentMessage {
            message_id: message_id.into(),
            turn_id: "turn".into(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: vec![],
            created_at: occurred_at,
            completed_at: Some(occurred_at),
        }),
    }
}

async fn admit(f: &Fixture, origin: Option<AutomationTurnOrigin>) -> TalosResult<()> {
    let started = AgentEvent {
        identity: AgentTurnRef::new("session", "turn"),
        sequence: 1,
        occurred_at: 1,
        payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
    };
    let message = user_msg_event(2, 1, "m");
    let AgentEventPayload::MessageCompleted(input) = message.payload.clone() else {
        unreachable!()
    };
    let command = AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            context: context(),
            input,
            automation_origin: origin,
            delivery_input: None,
            command: None,
            subagent_limit: None,
            intent: AgentRunIntent::Start,
        }),
    };
    f.automation
        .history
        .admit(&session(), &command, vec![started, message], &checkpoint(2))
        .await
}
#[tokio::test]
async fn active_sessions_orders_goals_and_deduplicates_loops() {
    let f = fixture().await;
    let store = &f.automation;
    store.create_goal(&goal("goal"), None).await.unwrap();
    let mut other = context();
    other.session.session_id = "another".into();
    store
        .register_session("owner", &other, false, PEER)
        .await
        .unwrap();
    let mut first = task();
    first.session_id = other.session.session_id;
    let second = SessionLoop {
        id: "second".into(),
        ..first.clone()
    };
    store.create_loop(&first).await.unwrap();
    store.create_loop(&second).await.unwrap();
    assert_eq!(
        store.active_sessions().await.unwrap(),
        ["another", "session"]
    );
    store.clear_loop(&first).await.unwrap();
    store.clear_loop(&second).await.unwrap();
    assert_eq!(store.active_sessions().await.unwrap(), ["session"]);
}

#[tokio::test]
async fn origin_and_cumulative_usage_are_bound_to_the_original_goal() {
    let f = fixture().await;
    admit(&f, None).await.unwrap();
    let g = goal("old");
    let identity = AgentTurnRef::new("session", "turn");
    f.automation.create_goal(&g, Some(&identity)).await.unwrap();
    for _ in 0..2 {
        f.automation
            .record_goal_evidence(&identity, "verified")
            .await
            .unwrap();
    }
    assert!(f
        .automation
        .record_goal_evidence(&identity, "replaced")
        .await
        .is_err());
    let reopened = WorkerExecutionStore::open(&f.dir.path().join("journal.sqlite"))
        .await
        .unwrap();
    assert_eq!(
        WorkerAutomationStore::new(Arc::new(reopened))
            .goal_evidence(&identity)
            .await
            .unwrap()
            .as_deref(),
        Some("verified")
    );
    f.automation.account_usage(&identity, 10, 2).await.unwrap();
    f.automation.account_usage(&identity, 10, 2).await.unwrap();
    f.automation.account_usage(&identity, 7, 2).await.unwrap();
    let previous = f.automation.goal("old").await.unwrap();
    let mut cleared = previous.clone();
    cleared.status = GoalStatus::Cleared;
    f.automation
        .replace_goal(&previous, &cleared)
        .await
        .unwrap();
    f.automation.create_goal(&goal("new"), None).await.unwrap();
    f.automation.account_usage(&identity, 16, 3).await.unwrap();
    assert_eq!(f.automation.goal("old").await.unwrap().tokens_used, 16);
    assert_eq!(f.automation.goal("new").await.unwrap().tokens_used, 0);
    assert_eq!(
        f.automation.origin(&identity).await.unwrap(),
        Some(AutomationTurnOrigin::Goal {
            goal_id: "old".into(),
            objective_revision: 1
        })
    );
}
#[tokio::test]
async fn clear_loop_retains_admitted_history_provenance() {
    let f = fixture().await;
    let l = task();
    f.automation.create_loop(&l).await.unwrap();
    let origin = AutomationTurnOrigin::Loop {
        loop_id: l.id.clone(),
        occurrence_id: "o".into(),
        config_revision: 1,
    };
    admit(&f, Some(origin.clone())).await.unwrap();
    let admitted = f.automation.loop_task(&l.id).await.unwrap();
    f.automation.clear_loop(&admitted).await.unwrap();
    assert_eq!(
        f.automation
            .origin(&AgentTurnRef::new("session", "turn"))
            .await
            .unwrap(),
        Some(origin)
    );
}
#[tokio::test]
async fn later_user_steer_does_not_inherit_triggering_input_origin() {
    let f = fixture().await;
    admit(&f, None).await.unwrap();
    let identity = AgentTurnRef::new("session", "turn");
    f.automation
        .create_goal(&goal("g"), Some(&identity))
        .await
        .unwrap();
    f.automation
        .history
        .append(
            &session(),
            vec![user_msg_event(3, 2, "steer-message")],
            &checkpoint(3),
            None,
        )
        .await
        .unwrap();
    let binding = f.automation.input_origin(&identity).await.unwrap().unwrap();
    assert_eq!(binding.message_id, "m");
    assert_ne!(binding.message_id, "steer-message");
}
#[tokio::test]
async fn tool_call_identity_allows_multiple_loops_without_duplicate_or_clear_revival() {
    let f = fixture().await;
    admit(&f, None).await.unwrap();
    let identity = AgentTurnRef::new("session", "turn");
    let first = task();
    let stored = f
        .automation
        .create_loop_for_call(&first, &identity, "call-1")
        .await
        .unwrap();
    assert_eq!(stored, first);
    let mut retry = task();
    retry.id = "discarded-proposal".into();
    assert_eq!(
        f.automation
            .create_loop_for_call(&retry, &identity, "call-1")
            .await
            .unwrap(),
        first
    );
    let mut second = task();
    second.id = "second".into();
    f.automation
        .create_loop_for_call(&second, &identity, "call-2")
        .await
        .unwrap();
    assert_eq!(f.automation.loops("session").await.unwrap().len(), 2);
    f.automation.clear_loop(&stored).await.unwrap();
    let late = f
        .automation
        .create_loop_for_call(&retry, &identity, "call-1")
        .await
        .unwrap();
    assert_eq!(late.id, "l");
    assert_eq!(late.status, LoopStatus::Stopped);
    assert!(f.automation.loop_task("l").await.is_err());
    assert_eq!(f.automation.loops("session").await.unwrap(), vec![second]);
}
#[tokio::test]
async fn original_session_deletion_cleans_definitions_without_foreign_key_assumptions() {
    let f = fixture().await;
    f.automation.create_loop(&task()).await.unwrap();
    f.automation.history.retire(&session()).await.unwrap();
    assert!(f.automation.loop_task("l").await.is_err());
    assert!(f
        .automation
        .register_session("owner", &context(), false, PEER)
        .await
        .is_err());
}

#[tokio::test]
async fn automation_reopens_before_first_turn_and_fences_stale_revisions() {
    let f = fixture().await;
    let initial = goal("active");
    f.automation.create_goal(&initial, None).await.unwrap();
    assert!(f
        .automation
        .register_session("other", &context(), false, PEER)
        .await
        .is_err());
    let path = f.dir.path().join("journal.sqlite");
    drop(f.automation);
    let automation =
        WorkerAutomationStore::new(Arc::new(WorkerExecutionStore::open(&path).await.unwrap()));
    assert_eq!(automation.active_sessions().await.unwrap(), vec!["session"]);
    assert_eq!(
        automation.snapshot("session").await.unwrap().goal,
        Some(initial.clone())
    );
    assert!(automation.create_loop(&task()).await.is_err());
    let mut updated = initial.clone();
    updated.objective_revision += 1;
    automation.replace_goal(&initial, &updated).await.unwrap();
    assert!(automation.replace_goal(&initial, &updated).await.is_err());
    let f = Fixture {
        dir: f.dir,
        automation,
    };
    assert!(admit(
        &f,
        Some(AutomationTurnOrigin::Goal {
            goal_id: initial.id,
            objective_revision: 1
        })
    )
    .await
    .is_err());
    assert!(f
        .automation
        .history
        .active_turn_state("session")
        .await
        .unwrap()
        .is_none());
    admit(
        &f,
        Some(AutomationTurnOrigin::Goal {
            goal_id: updated.id,
            objective_revision: 2,
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        f.automation
            .goal("active")
            .await
            .unwrap()
            .latest_turn_id
            .as_deref(),
        Some("turn")
    );
}

#[tokio::test]
async fn legacy_definitions_import_atomically_and_retries_preserve_changes() {
    let f = fixture().await;
    let owner = "owner";
    let mut legacy = agent_protocol::AutomationImport {
        goals: vec![goal("g")],
        ..Default::default()
    };
    legacy.goals[0].status = GoalStatus::Complete;
    legacy.loops.push(agent_protocol::ImportedLoop {
        definition: task(),
        activation_turn_id: Some("t".into()),
        activation_call_id: Some("call".into()),
        cleared: false,
        pending_turn_id: None,
    });
    legacy.loops[0].definition.session_id = "wrong".into();
    assert!(f
        .automation
        .import_session(owner, &context(), &legacy, false, PEER)
        .await
        .is_err());
    assert!(f.automation.goals("session").await.unwrap().is_empty());
    legacy.loops[0].definition.session_id = "session".into();
    legacy.goals[0].status = GoalStatus::Paused;
    assert!(f
        .automation
        .import_session(owner, &context(), &legacy, false, PEER)
        .await
        .is_err());
    legacy.goals[0].status = GoalStatus::Complete;
    f.automation
        .import_session(owner, &context(), &legacy, false, PEER)
        .await
        .unwrap();
    f.automation.clear_loop(&task()).await.unwrap();
    f.automation
        .import_session(owner, &context(), &legacy, false, PEER)
        .await
        .unwrap();
    assert!(f.automation.loops("session").await.unwrap().is_empty());
    assert!(f
        .automation
        .import_session("other", &context(), &legacy, false, PEER)
        .await
        .is_err());
    assert_eq!(f.automation.goals("session").await.unwrap(), legacy.goals);
    let page = talos_types::AutomationListRequest {
        session_id: None,
        scope: talos_types::AutomationListScope::Ended,
        cursor: None,
        limit: None,
    };
    assert_eq!(
        f.automation
            .list(owner, false, &page)
            .await
            .unwrap()
            .data
            .len(),
        1
    );
    assert!(f
        .automation
        .list(owner, true, &page)
        .await
        .unwrap()
        .data
        .is_empty());
}

#[tokio::test]
async fn pending_settlement_and_receipt_survive_restart_without_replaying_ordinary_turns() {
    use agent_protocol::AgentExecutionSettlement;
    use talos_agent_api::{AgentStopReason, AgentTurnCompleted};
    let f = fixture().await;
    assert!(f
        .automation
        .register_session("owner", &context(), true, PEER)
        .await
        .is_err());
    admit(&f, None).await.unwrap();
    let turn = AgentTurnRef::new("session", "turn");
    f.automation
        .create_goal(&goal("g"), Some(&turn))
        .await
        .unwrap();
    let terminal = crate::execution::test_fixtures::event(
        3,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    f.automation
        .history
        .append(
            &session(),
            vec![terminal.clone()],
            &checkpoint(3),
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
    let path = f.dir.path().join("journal.sqlite");
    drop(f.automation);
    let automation =
        WorkerAutomationStore::new(Arc::new(WorkerExecutionStore::open(&path).await.unwrap()));
    assert_eq!(
        automation.pending_settlements(None).await.unwrap(),
        vec![terminal.clone()]
    );
    assert!(automation
        .pending_settlements(Some("other"))
        .await
        .unwrap()
        .is_empty());
    automation.mark_settled(&terminal).await.unwrap();
    automation.mark_settled(&terminal).await.unwrap();
    drop(automation);
    let automation =
        WorkerAutomationStore::new(Arc::new(WorkerExecutionStore::open(&path).await.unwrap()));
    assert!(automation
        .pending_settlements(None)
        .await
        .unwrap()
        .is_empty());
    assert!(matches!(
        automation.history.settlement(&turn).await.unwrap(),
        Some((
            _,
            AgentExecutionSettlement::Finished {
                missing_registration: None,
                ..
            }
        ))
    ));
}
