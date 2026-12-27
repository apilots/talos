use super::*;
use talos_agent_api::{AgentContinuationRef, AgentPendingInput};
use talos_types::{ExternalPermissionParams, PendingUserAction, UserActionParams, UserActionState};

async fn wait(
    store: &SqliteExecutionStore,
    scope: &AgentSessionContext,
    sequence: u64,
    params: UserActionParams,
) {
    let mut pending = event(
        sequence,
        AgentEventPayload::WaitingForInput(AgentPendingInput::UserAction {
            action: PendingUserAction {
                action_id: format!("private-{sequence}"),
                call_id: "call".into(),
                item_id: None,
                state: UserActionState::Pending,
                params,
            },
        }),
    );
    pending.identity.session_id.clone_from(&scope.session_id);
    store
        .record_waiting_continuation(
            scope,
            &pending.identity,
            sequence,
            &AgentContinuationRef {
                opaque_id: "private".into(),
            },
        )
        .await
        .unwrap();
    store
        .append(
            scope,
            vec![pending],
            &checkpoint(sequence),
            Some(AgentExecutionSettlement::WaitingForInput {
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn only_current_user_actions_link_to_their_original_work() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("execution.sqlite");
    let (mut scope, fact, _) = parallel_handoff(&db).await;
    let store = SqliteExecutionStore::open(&db).await.unwrap();
    let branches = || store.agent_delegations("session");
    let branch = branches().await.unwrap().remove(0);
    let delivery = store.agent_delivery(&branch.id).await.unwrap().unwrap();
    scope.session_kind = SessionKind::Work;
    scope.session_id.clone_from(&delivery.target_session);
    start(&store, &scope, Some(delivery.origin())).await;
    assert!(branches().await.unwrap()[0].waiting_session_ids.is_none());
    wait(
        &store,
        &scope,
        3,
        UserActionParams::Question(Default::default()),
    )
    .await;
    let question: i64 = sqlx::query_scalar(
        "SELECT event_offset FROM execution_events WHERE session_id=? AND sequence=3",
    )
    .bind(&scope.session_id)
    .fetch_one(&store.pool)
    .await
    .unwrap();
    let visible = branches().await.unwrap();
    assert_eq!(
        visible[0].waiting_session_ids,
        Some(vec![scope.session_id.clone()])
    );
    assert!(visible[1].waiting_session_ids.is_none());
    assert!(!serde_json::to_string(&visible).unwrap().contains("private"));
    wait(
        &store,
        &scope,
        4,
        UserActionParams::DynamicToolResult(talos_types::DynamicToolResultParams {
            tool_name: "private".into(),
        }),
    )
    .await;
    assert!(branches().await.unwrap()[0].waiting_session_ids.is_none());
    wait(
        &store,
        &scope,
        5,
        UserActionParams::ExternalPermission(ExternalPermissionParams {
            title: "private".into(),
            description: None,
            subject: None,
            options: vec![],
        }),
    )
    .await;
    // The first query raced a resume: the old event still belongs to this Turn.
    assert!(!store
        .waiting_user_action(&scope.session_id, question)
        .await
        .unwrap());
    assert_eq!(branches().await.unwrap(), visible);
    let edit = review::correction(&store, &fact).await;
    let update = Action::Continue {
        file_ids: vec![],
        work: branch.id,
        revision: 1,
        objective: "Also check the fix".into(),
    };
    store
        .commit_agent_terminal(&edit, Some(&handoff(edit.request)), vec![update])
        .await
        .unwrap();
    let queued = branches().await.unwrap().pop().unwrap();
    assert!(queued.queued);
    assert_eq!(queued.waiting_session_ids, visible[0].waiting_session_ids);
    let live = store
        .stop_agent_branch("session", &queued.id)
        .await
        .unwrap();
    assert_eq!(
        live,
        [talos_agent_api::AgentTurnRef::new(scope.session_id, "turn")]
    );
    assert_eq!(branches().await.unwrap(), visible[1..]);
}

#[tokio::test]
async fn peer_request_links_parallel_responders_only_while_authorized() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("execution.sqlite");
    let (mut scope, _, _) = parallel_handoff(&db).await;
    let store = SqliteExecutionStore::open(&db).await.unwrap();
    // Make the fixture's handoff the private response to an admitted peer request.
    for sql in [
        "INSERT INTO agent_teams(team_id,user_id,name,name_key) VALUES('team','alice','Team','team')",
        "UPDATE agents SET team_id='team'",
        "INSERT INTO agents(agent_id,user_id,conversation_session_id,name_key,team_id)
            VALUES('leader','alice','primary','leader','team')",
    ] {
        sqlx::query(sql).execute(&store.pool).await.unwrap();
    }
    let owner = AgentSessionContext {
        session_id: "primary".into(),
        bound_agent_id: Some("leader".into()),
        ..scope.clone()
    };
    let offset = run(&store, &owner, None).await;
    sqlx::query(
        "INSERT INTO agent_decisions(source_offset,request_id,public_outcome)
        SELECT ?,'root',public_outcome FROM agent_decisions",
    )
    .bind(offset)
    .execute(&store.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO agent_operations(operation_id,source_offset,sender,recipient,purpose,request_id,
            target_session,target_generation,revision,brief,state,admitted_turn,created_at)
          VALUES('turn',?,'leader','g1','request','turn','session',0,0,'private','admitted','turn',1)")
        .bind(offset).execute(&store.pool).await.unwrap();
    let mut sessions = Vec::new();
    scope.session_kind = SessionKind::Work;
    for (_, id, _) in store.pending_agent_deliveries(None).await.unwrap() {
        let delivery = store.agent_delivery(&id).await.unwrap().unwrap();
        scope.session_id.clone_from(&delivery.target_session);
        start(&store, &scope, Some(delivery.origin())).await;
        wait(
            &store,
            &scope,
            3,
            UserActionParams::Question(Default::default()),
        )
        .await;
        sessions.push(scope.session_id.clone());
    }
    sessions.sort();
    assert_eq!(sessions.len(), 2);
    let branches = || store.agent_delegations("primary");
    assert_eq!(
        branches().await.unwrap()[0].waiting_session_ids,
        Some(sessions)
    );
    for sql in [
        "UPDATE agents SET team_id=NULL WHERE agent_id='leader'",
        "UPDATE agents SET team_id='team',user_id='bob' WHERE agent_id='leader'",
    ] {
        sqlx::query(sql).execute(&store.pool).await.unwrap();
        assert!(branches().await.unwrap()[0].waiting_session_ids.is_none());
    }
    sqlx::query("UPDATE agents SET user_id='alice' WHERE agent_id='leader'")
        .execute(&store.pool)
        .await
        .unwrap();
    assert_eq!(
        store
            .stop_agent_branch("primary", "turn")
            .await
            .unwrap()
            .len(),
        2
    );
    assert!(branches().await.unwrap().is_empty());
}
