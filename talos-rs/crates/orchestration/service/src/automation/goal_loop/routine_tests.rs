use super::*;
use crate::automation::SessionAutomationService;
use agent_protocol::{
    AgentContext, AgentExecutionCommand, AgentExecutionSettlement, AgentRunIntent, AgentRunParams,
};
use talos_agent_api::{
    AgentEventPayload, AgentRunMetrics, AgentStopReason, AgentTurnCompleted, AgentTurnStarted,
    PrimaryTurnOutcomeKind as Kind, PrimaryTurnOutcomeNotice as Notice,
};
use talos_store::{
    test_fixtures as journal,
    work::{Action, Delivery, Terminal},
    SqliteExecutionAutomationStore, SqliteExecutionStore,
};

fn context() -> AgentContext {
    let mut ctx = crate::test_support::turn::context(AgentTurnRef::new("session", "turn"));
    ctx.session = journal::session();
    ctx.session.session_kind = SessionKind::Primary;
    ctx.session.bound_agent_id = Some("g1".into());
    ctx
}

async fn execute_step(
    service: &SessionAutomationService,
    turn: &str,
    source: Option<AutomationTurnOrigin>,
    delivery: Option<Delivery>,
    stop: bool,
) {
    let db = &service.execution;
    let mut ctx = context();
    ctx.turn_id = turn.into();
    let work = delivery.as_ref().is_some_and(|d| d.purpose == "work");
    if let Some(d) = &delivery {
        ctx.session.session_id = d.target_session.clone();
        if work {
            ctx.session.session_kind = SessionKind::Work;
        }
    }
    let id = AgentTurnRef::new(&ctx.session.session_id, turn);
    let AgentExecutionCommand::Input { params } = journal::command() else {
        unreachable!()
    };
    let mut input = params.input;
    input.message_id = format!("message-{turn}");
    input.turn_id = turn.into();
    let cmd = AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            agent_origin: delivery.as_ref().map(Delivery::origin),
            session_input: None,
            context: ctx.clone(),
            input: input.clone(),
            automation_origin: source.clone(),
            command: None,
            subagent_limit: None,
            intent: AgentRunIntent::Start,
        }),
    };
    let mut start = journal::event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    start.identity = id.clone();
    let mut message = journal::event(2, AgentEventPayload::MessageCompleted(input));
    message.identity = id.clone();
    db.admit(
        &ctx.session,
        &cmd,
        vec![start, message],
        &journal::checkpoint(2),
    )
    .await
    .unwrap();
    let prompt = db
        .routine_instruction(
            &id.session_id,
            turn,
            delivery.as_ref().map(|d| d.request_id.as_str()),
        )
        .await
        .unwrap();
    assert_eq!(
        prompt.is_some(),
        !work && !stop && (source.is_some() || delivery.is_some())
    );
    let mut terminal = journal::event(
        3,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    terminal.identity = id.clone();
    terminal.occurred_at = if source.is_some() { 10 } else { 20 };
    let mut metrics = AgentRunMetrics::default();
    metrics.usage.total_tokens = 7;
    db.append(
        &ctx.session,
        vec![terminal],
        &journal::checkpoint(3),
        Some(AgentExecutionSettlement::Finished {
            missing_registration: None,
            memory_usage: vec![],
            metrics,
        }),
    )
    .await
    .unwrap();
    assert!(service
        .store
        .pending_settlements(None)
        .await
        .unwrap()
        .is_empty());
    let offset =
        sqlx::query_scalar("SELECT max(event_offset) FROM execution_events WHERE session_id=?")
            .bind(&id.session_id)
            .fetch_one(journal::pool(db))
            .await
            .unwrap();
    let fact = Terminal {
        session: &id.session_id,
        generation: 0,
        turn,
        offset,
        agent: "g1",
        request: delivery.as_ref().map_or(turn, |d| d.request_id.as_str()),
        at: 20,
    };
    let notice = (!work).then_some(Notice {
        kind: if source.is_some() {
            Kind::Handoff
        } else {
            Kind::Reply
        },
        request_id: Some(fact.request.into()),
        agent_ids: vec![],
        file_ids: None,
        text: None,
        error: None,
    });
    let actions = if work {
        vec![Action::Finish("passed".into(), vec![])]
    } else if source.is_some() {
        vec![Action::Assign {
            objective: "test".into(),
            file_ids: vec![],
            project: None,
        }]
    } else {
        vec![]
    };
    db.commit_agent_terminal(&fact, notice.as_ref(), actions)
        .await
        .unwrap();
    for _ in 0..2 {
        let goal = service
            .store
            .snapshot("session")
            .await
            .unwrap()
            .goal
            .is_some();
        let evidence = goal.then(|| "test passed".into());
        let decision = (!goal).then_some(LoopWakeDecision::Continue {
            delay_minutes: 3,
            reason: "review".into(),
        });
        service
            .settle_routine(&fact, notice.as_ref(), evidence, decision)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE execution_events SET settled=1 WHERE event_offset=?")
        .bind(offset)
        .execute(journal::pool(db))
        .await
        .unwrap();
}

#[tokio::test]
async fn routine_delegation_survives_restart_and_counts_only_linked_turns() {
    for (schedule, stop, budget) in [
        (None, false, 150),
        (None, false, 19),
        (None, true, 150),
        (Some(LoopSchedule::FixedInterval { minutes: 2 }), false, 150),
        (Some(LoopSchedule::ModelDecided {}), false, 150),
        (Some(LoopSchedule::ModelDecided {}), true, 150),
    ] {
        let (app, _) = fixture().await;
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("routine.sqlite");
        let mut service = app.automation().unwrap().as_ref().clone();
        service.execution = Arc::new(SqliteExecutionStore::open(&path).await.unwrap());
        service.store = SqliteExecutionAutomationStore::new(service.execution.clone());
        sqlx::query("INSERT INTO agents(agent_id,user_id,conversation_session_id) VALUES('g1','alice','session')").execute(journal::pool(&service.execution)).await.unwrap();
        service
            .store
            .register_session("alice", &context(), "peer")
            .await
            .unwrap();
        let origin = if let Some(schedule) = schedule.clone() {
            let task = SessionLoop {
                id: "l".into(),
                session_id: "session".into(),
                prompt: "probe".into(),
                schedule,
                config_revision: 1,
                status: LoopStatus::Active,
                stop_reason: None,
                reason: None,
                next_due_at: None,
                latest_turn_id: None,
                created_at: 1,
                updated_at: 1,
            };
            service.store.create_loop(&task).await.unwrap();
            AutomationTurnOrigin::Loop {
                loop_id: "l".into(),
                config_revision: 1,
                occurrence_id: "tick".into(),
            }
        } else {
            let mut goal = goal("g", "session", GoalStatus::Active);
            goal.pause_reason = None;
            goal.token_budget = Some(budget);
            service.store.create_goal(&goal, None).await.unwrap();
            AutomationTurnOrigin::Goal {
                goal_id: "g".into(),
                objective_revision: 1,
            }
        };
        execute_step(&service, "turn", Some(origin), None, false).await;
        service.execution = Arc::new(SqliteExecutionStore::open(&path).await.unwrap());
        service.store = SqliteExecutionAutomationStore::new(service.execution.clone());
        let key = if schedule.is_some() { "l" } else { "g" };
        if budget == 19 {
            let goal = service.store.goal(key).await.unwrap();
            assert_eq!(goal.pause_reason, Some(GoalPauseReason::BudgetExhausted));
            assert_eq!(goal.tokens_used, budget);
            assert!(service
                .execution
                .pending_agent_deliveries(None)
                .await
                .unwrap()
                .is_empty());
            continue;
        }
        // An unrelated user reply may contain convincing decision fields.
        execute_step(&service, "unrelated", None, None, false).await;
        if stop && schedule.is_none() {
            assert!(service
                .execution
                .stop_agent_request("session", "turn")
                .await
                .unwrap()
                .is_some());
            let goal = service.store.goal(key).await.unwrap();
            assert_eq!(goal.tokens_used, 12 + 7);
            assert_eq!(goal.pause_reason, Some(GoalPauseReason::UserCancelled));
            assert!(!service.store.routine_pending(key).await.unwrap());
            continue;
        }
        for turn in ["work", "reply"] {
            assert!(service.store.routine_pending(key).await.unwrap());
            let entries = service
                .execution
                .pending_agent_deliveries(None)
                .await
                .unwrap();
            assert_eq!(entries.len(), 1);
            let delivery = service
                .execution
                .agent_delivery(&entries[0].1)
                .await
                .unwrap()
                .unwrap();
            if stop && turn == "reply" {
                let task = service.store.loop_task(key).await.unwrap();
                service
                    .stop(&task, LoopStopReason::UserStopped, None, 15)
                    .await
                    .unwrap();
            }
            execute_step(
                &service,
                turn,
                None,
                Some(delivery),
                stop && turn == "reply",
            )
            .await;
        }
        assert!(!service.store.routine_pending(key).await.unwrap());
        if let Some(schedule) = schedule {
            let task = service.store.loop_task(key).await.unwrap();
            if stop {
                assert_eq!(task.stop_reason, Some(LoopStopReason::UserStopped));
                assert!(task.next_due_at.is_none());
            } else {
                assert_eq!(
                    task.next_due_at,
                    Some(if matches!(schedule, LoopSchedule::ModelDecided {}) {
                        200
                    } else {
                        140
                    })
                );
            }
        } else {
            let goal = service.store.goal(key).await.unwrap();
            assert_eq!(goal.status, GoalStatus::Complete);
            assert_eq!(goal.tokens_used, 12 + 3 * 7);
        }
    }
}
