use super::*;
use crate::execution::test_fixtures::{checkpoint, command, event, session};
use agent_protocol::{AgentExecutionCommand, AgentExecutionSettlement, AgentSessionContext};
use talos_agent_api::{
    AgentEventPayload, AgentTurnStarted, PrimaryTurnOutcomeKind, PrimaryTurnOutcomeNotice,
};
use talos_types::SessionKind;

async fn run(
    store: &SqliteExecutionStore,
    scope: &AgentSessionContext,
    origin: Option<AgentInputOrigin>,
) -> i64 {
    let mut cmd = command();
    let AgentExecutionCommand::Input { params } = &mut cmd else {
        unreachable!()
    };
    params.agent_origin = origin;
    params.bound_agent_id = scope.bound_agent_id.clone();
    params.identity.session_id.clone_from(&scope.session_id);
    let mut start = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    start.identity = params.identity.clone();
    let mut input = event(2, AgentEventPayload::MessageCompleted(params.input.clone()));
    input.identity = params.identity.clone();
    let mut end = event(
        3,
        AgentEventPayload::TurnCompleted(talos_agent_api::AgentTurnCompleted {
            stop_reason: talos_agent_api::AgentStopReason::EndTurn,
        }),
    );
    end.identity = params.identity.clone();
    store
        .admit(scope, &cmd, vec![start, input], &checkpoint(2))
        .await
        .unwrap();
    store
        .append(
            scope,
            vec![end],
            &checkpoint(3),
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                metrics: Default::default(),
                memory_usage: vec![],
            }),
        )
        .await
        .unwrap();
    sqlx::query_scalar("SELECT max(event_offset) FROM execution_events WHERE session_id=?")
        .bind(&scope.session_id)
        .fetch_one(&store.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn parallel_work_replays_once_and_returns_only_after_both_results() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("execution.sqlite");
    let store = SqliteExecutionStore::open(&db).await.unwrap();
    sqlx::query("INSERT INTO agents(agent_id,user_id,conversation_session_id) VALUES('g1','alice','session')")
        .execute(&store.pool).await.unwrap();
    let mut scope = session();
    scope.session_kind = SessionKind::Primary;
    scope.bound_agent_id = Some("g1".into());
    let offset = run(&store, &scope, None).await;
    let terminal = Terminal {
        session: "session",
        generation: 0,
        turn: "turn",
        offset,
        agent: "g1",
        request: "turn",
        at: 1,
    };
    let notice = PrimaryTurnOutcomeNotice {
        kind: PrimaryTurnOutcomeKind::Handoff,
        text: None,
        error: None,
    };
    for _ in 0..2 {
        let tasks = ["implement", "review"].map(|objective| Action::Assign {
            objective: objective.to_owned(),
            project: None,
        });
        assert_eq!(
            store
                .commit_agent_terminal(&terminal, Some(&notice), tasks.into())
                .await
                .unwrap(),
            Some(notice.clone())
        );
    }
    assert!(store
        .pending_agent_deliveries(None)
        .await
        .unwrap()
        .is_empty());
    sqlx::query("UPDATE execution_events SET settled=1 WHERE event_offset=?")
        .bind(offset)
        .execute(&store.pool)
        .await
        .unwrap();
    drop(store);
    let store = SqliteExecutionStore::open(&db).await.unwrap();
    let jobs = store.pending_agent_deliveries(None).await.unwrap();
    assert_eq!(jobs.len(), 2);
    for (index, (_, id)) in jobs.iter().enumerate() {
        let d = store.agent_delivery(id).await.unwrap().unwrap();
        scope.session_id.clone_from(&d.target_session);
        scope.session_kind = SessionKind::Work;
        let done = run(&store, &scope, Some(d.origin())).await;
        assert!(store.agent_delivery(id).await.unwrap().is_none());
        let work = Terminal {
            session: &scope.session_id,
            offset: done,
            ..terminal
        };
        store
            .commit_agent_terminal(&work, None, vec![Action::Finish(format!("result{index}"))])
            .await
            .unwrap();
        sqlx::query("UPDATE execution_events SET settled=1 WHERE event_offset=?")
            .bind(done)
            .execute(&store.pool)
            .await
            .unwrap();
        assert_eq!(store.pending_agent_deliveries(None).await.unwrap().len(), 1);
    }
    let reply = store
        .agent_delivery(&format!("return_{offset}"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply.target_session, "session");
    assert!(reply.brief.contains("result0") && reply.brief.contains("result1"));
    assert_eq!(
        store.collaboration("g1", None).await.unwrap().recent.len(),
        2
    );
}
