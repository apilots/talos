use super::*;
use crate::execution::test_fixtures::{checkpoint, command, event, session};
use agent_protocol::{AgentExecutionCommand, AgentExecutionSettlement, AgentSessionContext};
use talos_agent_api::{
    AgentEventPayload, AgentTurnStarted, PrimaryTurnOutcomeKind, PrimaryTurnOutcomeNotice,
};
use talos_types::SessionKind;

async fn start(
    store: &SqliteExecutionStore,
    scope: &AgentSessionContext,
    origin: Option<AgentInputOrigin>,
) {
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
    store
        .admit(scope, &cmd, vec![start, input], &checkpoint(2))
        .await
        .unwrap();
}

async fn run(
    store: &SqliteExecutionStore,
    scope: &AgentSessionContext,
    origin: Option<AgentInputOrigin>,
) -> i64 {
    start(store, scope, origin).await;
    let mut end = event(
        3,
        AgentEventPayload::TurnCompleted(talos_agent_api::AgentTurnCompleted {
            stop_reason: talos_agent_api::AgentStopReason::EndTurn,
        }),
    );
    end.identity.session_id.clone_from(&scope.session_id);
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

fn handoff(request: &str) -> PrimaryTurnOutcomeNotice {
    PrimaryTurnOutcomeNotice {
        kind: PrimaryTurnOutcomeKind::Handoff,
        request_id: Some(request.into()),
        agent_ids: vec![],
        file_ids: None,
        text: None,
        error: None,
    }
}

async fn open_store(dir: &tempfile::TempDir) -> SqliteExecutionStore {
    SqliteExecutionStore::open(&dir.path().join("execution.sqlite"))
        .await
        .unwrap()
}

async fn run_primary(
    store: &SqliteExecutionStore,
    agent: &'static str,
) -> (AgentSessionContext, Terminal<'static>) {
    let owner = AgentSessionContext {
        session_kind: SessionKind::Primary,
        bound_agent_id: Some(agent.into()),
        ..session()
    };
    let offset = run(store, &owner, None).await;
    let fact = Terminal {
        session: "session",
        generation: 0,
        turn: "turn",
        offset,
        agent,
        request: "turn",
        at: 1,
    };
    (owner, fact)
}

async fn settle(store: &SqliteExecutionStore, offset: i64) {
    sqlx::query("UPDATE execution_events SET settled=1 WHERE event_offset=?")
        .bind(offset)
        .execute(&store.pool)
        .await
        .unwrap();
}

async fn finish_work(
    store: &SqliteExecutionStore,
    primary: &AgentSessionContext,
    fact: &Terminal<'_>,
    delivery: &Delivery,
    result: Action,
) -> i64 {
    let scope = AgentSessionContext {
        session_id: delivery.target_session.clone(),
        session_kind: SessionKind::Work,
        ..primary.clone()
    };
    let offset = run(store, &scope, Some(delivery.origin())).await;
    let id = &delivery.operation_id;
    assert!(store.agent_delivery(id).await.unwrap().is_none());
    let cleared: bool =
        sqlx::query_scalar("SELECT file_ids IS NULL FROM agent_operations WHERE operation_id=?")
            .bind(id)
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert!(cleared);
    let work = Terminal {
        session: &scope.session_id,
        offset,
        ..*fact
    };
    store
        .commit_agent_terminal(&work, None, vec![result])
        .await
        .unwrap();
    offset
}

async fn parallel_handoff(
    store: &SqliteExecutionStore,
) -> (AgentSessionContext, Terminal<'static>, i64) {
    sqlx::query("INSERT INTO agents(agent_id,user_id,conversation_session_id) VALUES('g1','alice','session')")
        .execute(&store.pool).await.unwrap();
    let (scope, terminal) = run_primary(store, "g1").await;
    let offset = terminal.offset;
    use crate::timeline::{DeliveryWrite, PositionQuery};
    assert!(store.has_unsettled_terminal(&scope).await.unwrap());
    let public = store
        .timeline_positions(&scope, 0, &PositionQuery::default())
        .await
        .unwrap()
        .positions;
    assert_eq!(public.len(), 1);
    assert_eq!(public[0].sequence, Some(2));
    assert!(!public[0].terminal);
    let notice = handoff(terminal.request);
    for _ in 0..2 {
        let tasks = ["implement", "review"].map(|objective| Action::Assign {
            title: None,
            file_ids: vec!["input".into()],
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
    store
        .append_notice(
            &scope,
            0,
            talos_agent_api::TimelineSystemNotice::primary_outcome(
                talos_agent_api::AgentTurnRef::new("session", "turn"),
                1,
                notice,
            ),
            Some(format!("settled:{offset}")),
        )
        .await
        .unwrap();
    let page = store
        .timeline_positions(
            &scope,
            0,
            &PositionQuery {
                after: Some(public[0].event_seq),
                limit: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(page.positions[0].terminal);
    store
        .update_delivery(
            &scope,
            0,
            DeliveryWrite::Acknowledge {
                after: 0,
                through: offset,
            },
        )
        .await
        .unwrap();
    store
        .update_delivery(&scope, 0, DeliveryWrite::Settle { offset })
        .await
        .unwrap();
    assert!(!store.has_unsettled_terminal(&scope).await.unwrap());
    (scope, terminal, page.positions[0].event_seq)
}

#[tokio::test]
async fn parallel_work_replays_once_and_returns_only_after_both_results() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_store(&dir).await;
    use crate::timeline::PositionQuery;
    let (primary, terminal, handoff_seq) = parallel_handoff(&store).await;
    let offset = terminal.offset;
    drop(store);
    let store = open_store(&dir).await;
    let jobs = store.pending_agent_deliveries(None).await.unwrap();
    assert_eq!(jobs.len(), 2);
    for (index, (_, id, _)) in jobs.iter().enumerate() {
        let d = store.agent_delivery(id).await.unwrap().unwrap();
        assert_eq!(d.file_ids.as_deref(), Some(r#"["input"]"#));
        let result = Action::Finish(
            format!("result{index}"),
            vec!["shared".into(), format!("output{index}")],
        );
        let done = finish_work(&store, &primary, &terminal, &d, result).await;
        settle(&store, done).await;
        assert_eq!(store.pending_agent_deliveries(None).await.unwrap().len(), 1);
    }
    let reply = store
        .agent_delivery(&format!("return_{offset}"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply.target_session, "session");
    assert_eq!(
        reply.file_ids.as_deref(),
        Some(r#"["output0","output1","shared"]"#)
    );
    assert!(store
        .stop_agent_request("foreign", "turn")
        .await
        .unwrap()
        .is_none());
    for _ in 0..2 {
        let live = store
            .stop_agent_request("session", "turn")
            .await
            .unwrap()
            .unwrap();
        assert!(live.is_empty());
        assert!(store
            .agent_delivery(&reply.operation_id)
            .await
            .unwrap()
            .is_none());
    }
    drop(store);
    let store = open_store(&dir).await;
    let projected = store
        .timeline_positions(&primary, 0, &PositionQuery::default())
        .await
        .unwrap();
    assert_eq!(projected.positions.len(), 2);
    let last = &projected.positions[1];
    assert!(last.terminal);
    assert_eq!(last.event_seq, handoff_seq);
    let talos_agent_api::TimelineEventPayload::SystemNotice(public) =
        &last.notice.as_ref().unwrap().event
    else {
        panic!("missing stopped outcome")
    };
    let stopped = public.primary_outcome_notice().unwrap();
    assert_eq!(stopped.kind, PrimaryTurnOutcomeKind::Stopped);
    assert_eq!(stopped.request_id.as_deref(), Some("turn"));
    let original:String=sqlx::query_scalar("SELECT json_extract(notice_json,'$.notice.content.data.kind') FROM timeline WHERE event_seq=?")
        .bind(last.event_seq).fetch_one(&store.pool).await.unwrap();
    assert_eq!(original, "handoff");
    assert!(reply.brief.contains("result0") && reply.brief.contains("result1"));
    assert_eq!(
        store.collaboration("g1", None).await.unwrap().recent.len(),
        2
    );
}

#[tokio::test]
async fn failed_work_returns_a_blocker_without_a_reviewable_result_or_files() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_store(&dir).await;
    let (primary, terminal, _) = parallel_handoff(&store).await;
    for (_, id, _) in store.pending_agent_deliveries(None).await.unwrap() {
        let job = store.agent_delivery(&id).await.unwrap().unwrap();
        finish_work(&store, &primary, &terminal, &job, Action::Fail("No answer")).await;
    }
    let pending = store.pending_agent_deliveries(None).await.unwrap();
    assert_eq!(pending.len(), 1);
    let joined = store.agent_delivery(&pending[0].1).await.unwrap().unwrap();
    let results: Vec<serde_json::Value> = serde_json::from_str(&joined.brief).unwrap();
    assert_eq!(results.len(), 2);
    assert!(results
        .iter()
        .all(|r| r["status"] == "failed" && r["result"] == "No answer"));
    assert!(joined.file_ids.is_none());
    let snapshot = store.agent_delegations("session").await.unwrap();
    assert!(snapshot.completed_ids.is_empty());
    let scope = store.collaboration("g1", None).await.unwrap();
    assert!(scope.recent.iter().all(|work| !work.reviewable));
    assert!(scope.recent.iter().all(|work| work.title.is_none()));
    sqlx::query("UPDATE sessions SET title='Inspection' WHERE kind='work'")
        .execute(&store.pool)
        .await
        .unwrap();
    let scope = store.collaboration("g1", None).await.unwrap();
    assert_eq!(scope.recent[0].title.as_deref(), Some("Inspection"));
}

#[tokio::test]
async fn replaced_handoff_becomes_activity_only_after_last_live_branch() {
    use crate::timeline::{PositionFilter, PositionQuery};
    use talos_agent_api::TimelineEventPayload;
    let dir = tempfile::tempdir().unwrap();
    let store = open_store(&dir).await;
    let (scope, terminal, _) = parallel_handoff(&store).await;
    let offset = terminal.offset;
    for (index, expected) in [
        PrimaryTurnOutcomeKind::Handoff,
        PrimaryTurnOutcomeKind::Activity,
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query("UPDATE agent_operations SET state='replaced' WHERE operation_id=?")
            .bind(format!("agent_{offset}_{index}"))
            .execute(&store.pool)
            .await
            .unwrap();
        let page = store
            .timeline_positions(
                &scope,
                0,
                &PositionQuery {
                    filter: PositionFilter::Terminals,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(page.positions.len(), 1);
        let TimelineEventPayload::SystemNotice(projected) =
            &page.positions[0].notice.as_ref().unwrap().event
        else {
            panic!("missing outcome")
        };
        assert_eq!(projected.primary_outcome_notice().unwrap().kind, expected);
    }
}

#[tokio::test]
async fn clarification_never_includes_the_delegators_private_work() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_store(&dir).await;
    sqlx::query(
        "INSERT INTO agent_work(work_id,owner_id,request_id,objective,outcome,updated_at)
         VALUES('private','alice','user-turn','private brief','private result',1)",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_decisions(source_offset,request_id) VALUES(1,'user-turn'),(2,'branch')",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_operations(operation_id,source_offset,sender,recipient,purpose,request_id,
             target_session,target_generation,revision,brief,state,created_at)
         VALUES('branch',1,'alice','bob','request','branch','b',0,0,'review','admitted',1),
               ('question',2,'bob','alice','clarification','branch','a',0,0,'which file?','admitted',2)",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_work(work_id,owner_id,request_id,objective,updated_at)
        VALUES('active','bob','branch','review',1)",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO agent_operations(operation_id,source_offset,sender,recipient,purpose,request_id,
        target_session,target_generation,revision,brief,state,created_at)
        VALUES('second',1,'alice','bob','request','second','b',0,0,'other review','admitted',2)")
        .execute(&store.pool).await.unwrap();
    assert!(store
        .collaboration("bob", Some("second"))
        .await
        .unwrap()
        .recent
        .is_empty());
    let direct = store.collaboration("alice", None).await.unwrap();
    assert_eq!(direct.recent[0].work_id, "private");
    let delegated = store.collaboration("bob", Some("branch")).await.unwrap();
    assert_eq!(delegated.ancestors, ["alice"]);
    assert_eq!(delegated.recent[0].work_id, "active");
    let question = store.collaboration("alice", Some("branch")).await.unwrap();
    assert_eq!(question.question_from.as_deref(), Some("bob"));
    assert!(question.recent.is_empty());
    sqlx::query("UPDATE agent_operations SET state='stopped' WHERE operation_id='question'")
        .execute(&store.pool)
        .await
        .unwrap();
    let stopped = store.collaboration("alice", Some("branch")).await.unwrap();
    assert!(stopped.question_from.is_none());
    assert!(stopped.recent.is_empty());
}

#[tokio::test]
async fn primary_recall_prioritizes_explicit_ids_and_authorized_archived_summaries() {
    use talos_types::{AgentTurnRef, AgentUserContent, AgentUserInput};
    let dir = tempfile::tempdir().unwrap();
    let store = open_store(&dir).await;
    for statement in [
        "INSERT INTO agents(agent_id,user_id,conversation_session_id) VALUES('g1','alice','session')",
        "INSERT INTO agent_decisions(source_offset,request_id) VALUES(1,'parent')",
        "INSERT INTO agent_operations(operation_id,source_offset,sender,recipient,purpose,request_id,
            target_session,target_generation,revision,brief,state,created_at)
            VALUES('branch',1,'peer','g1','request','branch','session',0,0,'assignment','completed',1)",
        "INSERT INTO agent_work(work_id,owner_id,request_id,objective,outcome,updated_at) VALUES
            ('agent_1_0','g1','user','original',NULL,1),
            ('peer_task','g1','branch','orchid',NULL,2),
            ('foreign','g2','user','orchid',NULL,3),
            ('summary','g1','user','prior objective','Orchid results',280)",
        "INSERT INTO agent_work(work_id,owner_id,request_id,title,objective,updated_at)
            VALUES('archived','g1','user','Research','initial task',279)",
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<300)
            INSERT INTO agent_work(work_id,owner_id,request_id,objective,updated_at)
            SELECT 'recent_'||i,'g1','user','other task',i+10 FROM n",
    ] {
        sqlx::query(statement).execute(&store.pool).await.unwrap();
    }
    let input = agent_protocol::completed_agent_user_input(
        "turn",
        "message",
        AgentUserInput {
            content: vec![AgentUserContent::Text {
                text: "continue agent_1_0 orchid research peer_task foreign".into(),
            }],
        },
        1,
    )
    .unwrap();
    let binding = AgentSessionContext {
        session_kind: SessionKind::Primary,
        bound_agent_id: Some("g1".into()),
        ..session()
    };
    let run = crate::execution::test_fixtures::run_command(&binding, None, input.clone());
    let events = vec![
        event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {})),
        event(2, AgentEventPayload::MessageCompleted(input)),
    ];
    store
        .admit(&binding, &run, events, &checkpoint(2))
        .await
        .unwrap();
    let turn = AgentTurnRef::new("session", "turn");
    let scope = store
        .collaboration_for_turn("g1", None, &turn)
        .await
        .unwrap();
    let ids: Vec<_> = scope.recent.iter().map(|w| w.work_id.as_str()).collect();
    assert_eq!(ids.len(), RECENT_WORK_LIMIT);
    assert_eq!(
        &ids[..4],
        &["agent_1_0", "summary", "archived", "recent_300"]
    );
    assert_eq!(scope.recent[2].title.as_deref(), Some("Research"));
    assert!(scope.recent[1].reviewable);
    assert!(!scope.recent[0].reviewable);
    assert!(!ids.contains(&"peer_task") && !ids.contains(&"foreign"));
    sqlx::query("UPDATE agent_work SET request_id='return' WHERE work_id='recent_1'")
        .execute(&store.pool)
        .await
        .unwrap();
    let internal = store
        .collaboration_for_turn("g1", Some("return"), &turn)
        .await
        .unwrap();
    assert_eq!(internal.recent[0].work_id, "recent_1");
    assert!(!internal.recent.iter().any(|w| w.work_id == "agent_1_0"));
}

#[path = "review_tests.rs"]
mod review;

#[tokio::test]
async fn cancelling_one_branch_keeps_the_other_result_in_either_order() {
    for cancel_first in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir).await;
        let (scope, terminal, _) = parallel_handoff(&store).await;
        let snapshot = store.agent_delegations("session").await.unwrap();
        assert!(snapshot.completed_ids.is_empty());
        let branches = snapshot.items;
        assert_eq!(branches.len(), 2);
        assert!(branches.iter().all(|b| b.request_id == "turn" && b.queued));
        let id = &branches[0].id;
        assert!(store.stop_agent_branch("foreign", id).await.is_err());
        let cancel = || store.stop_agent_branch("session", id);
        if cancel_first {
            cancel().await.unwrap();
            assert_eq!(
                store.agent_delegations("session").await.unwrap().items,
                branches[1..]
            );
        }
        let delivery = store
            .agent_delivery(&branches[1].id)
            .await
            .unwrap()
            .unwrap();
        let result = Action::Finish("Retained".into(), vec!["kept".into()]);
        let offset = finish_work(&store, &scope, &terminal, &delivery, result).await;
        settle(&store, offset).await;
        cancel().await.unwrap();
        cancel().await.unwrap();
        let snapshot = store.agent_delegations("session").await.unwrap();
        assert!(snapshot.items.is_empty());
        assert_eq!(snapshot.completed_ids, [branches[1].id.clone()]);
        assert!(store
            .agent_delegations("foreign")
            .await
            .unwrap()
            .completed_ids
            .is_empty());
        assert!(store.agent_delivery(id).await.unwrap().is_none());
        let pending = store.pending_agent_deliveries(None).await.unwrap();
        assert_eq!(pending.len(), 1);
        let reply = store.agent_delivery(&pending[0].1).await.unwrap().unwrap();
        assert_eq!(reply.file_ids.as_deref(), Some(r#"["kept"]"#));
        assert!(reply.brief.contains("Retained") && reply.brief.contains("Cancelled."));
    }
}

#[path = "waiting_tests.rs"]
mod waiting;
