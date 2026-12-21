use super::*;

#[tokio::test]
async fn fork_reads_its_own_committed_prefix_after_the_parent_is_retired() {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    let source = session();
    let target = AgentSessionContext {
        definition: None,
        session_id: "child".into(),
        ..source.clone()
    };
    admit(&store).await;
    finish_turn(&store, &source, "turn", 2).await;
    let mut next = command();
    let AgentExecutionCommand::Input { params } = &mut next else {
        unreachable!()
    };
    params.input.message_id = "next-message".into();
    params.input.turn_id = "next-turn".into();
    params.identity.turn_id = "next-turn".into();
    let mut started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.identity.turn_id = "next-turn".into();
    store
        .admit(&source, &next, vec![started.clone()], &checkpoint(1))
        .await
        .unwrap();
    finish_turn(&store, &source, "next-turn", 2).await;

    store
        .fork_session_history(&source, &target, "turn", async { Ok(()) })
        .await
        .unwrap();
    store.retire(&source).await.unwrap();
    store
        .fork_session_history(&source, &target, "turn", async { Ok(()) })
        .await
        .unwrap();
    let result = read_page(&store, &target, None, 10).await;
    assert_eq!(
        result
            .events
            .iter()
            .map(|event| (&event.event.identity, event.event.sequence))
            .collect::<Vec<_>>(),
        vec![
            (&AgentTurnRef::new("child", "turn"), 1),
            (&AgentTurnRef::new("child", "turn"), 2)
        ],
    );
    assert_eq!(result.active_turn, None);
    let mut reuse = command();
    let AgentExecutionCommand::Input { params } = &mut reuse else {
        unreachable!()
    };
    params.identity.session_id = target.session_id.clone();
    let identity = params.identity.clone();
    assert!(store
        .admission(&target, &identity, &reuse)
        .await
        .unwrap()
        .is_none());
}

async fn fork_at_failed_turn() -> (
    tempfile::TempDir,
    WorkerExecutionStore,
    AgentSessionContext,
    i64,
) {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    crate::execution::test_fixtures::start(&store, "session", None, 1).await;
    let AgentExecutionCommand::Input { params } = command() else {
        unreachable!()
    };
    let mut metrics = AgentRunMetrics::default();
    metrics.usage.total_tokens = 1000;
    store
        .append(
            &session(),
            vec![
                event(2, AgentEventPayload::MessageCompleted(params.input)),
                event(
                    3,
                    AgentEventPayload::TurnCompleted(talos_agent_api::AgentTurnCompleted {
                        stop_reason: talos_agent_api::AgentStopReason::EndTurn,
                    }),
                ),
            ],
            &checkpoint(3),
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics,
            }),
        )
        .await
        .unwrap();
    let mut failed = command();
    let AgentExecutionCommand::Input { params } = &mut failed else {
        unreachable!()
    };
    params.identity.turn_id = "failed".into();
    params.input.turn_id = "failed".into();
    params.input.message_id = "failed-message".into();
    let mut started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.identity.turn_id = "failed".into();
    store
        .admit(&session(), &failed, vec![started], &checkpoint(1))
        .await
        .unwrap();
    let mut terminal = event(
        2,
        AgentEventPayload::TurnFailed(talos_agent_api::AgentTurnFailed {
            error: TalosError::new(ErrorCode::Cancelled, "Cancelled.").to_api_error(),
            retryable: false,
        }),
    );
    terminal.identity.turn_id = "failed".into();
    store
        .append(
            &session(),
            vec![terminal],
            &checkpoint(2),
            Some(finished_settlement()),
        )
        .await
        .unwrap();
    let child = AgentSessionContext {
        session_id: "child".into(),
        ..session()
    };
    let cutoff = store
        .fork_session_history(&session(), &child, "failed", async { Ok(()) })
        .await
        .unwrap();
    (directory, store, child, cutoff)
}

async fn child_statistics(store: &WorkerExecutionStore) -> agent_protocol::SessionStatistics {
    store
        .session_display(
            "alice",
            agent_protocol::SessionDisplayRequest {
                session_id: "child".into(),
                agent_id: "agent".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .statistics
        .unwrap()
}

#[tokio::test]
async fn failed_fork_boundary_excludes_inherited_cost_but_counts_new_child_work() {
    let (_directory, store, child, _) = fork_at_failed_turn().await;
    let inherited = child_statistics(&store).await;
    assert_eq!(inherited.message_count, 2);
    assert_eq!(inherited.tokens.unwrap().total_tokens, 0);
    let original: String = sqlx::query_scalar("SELECT request_json FROM turn_admissions WHERE session_id='session' AND turn_id='turn' ORDER BY first_offset LIMIT 1")
        .fetch_one(&store.pool).await.unwrap();
    let mut own: AgentExecutionCommand = decode(&original).unwrap();
    let AgentExecutionCommand::Run { params } = &mut own else {
        unreachable!()
    };
    params.context.session = child.clone();
    params.context.turn_id = "own".into();
    params.input.turn_id = "own".into();
    params.input.message_id = "own-message".into();
    let message = params.input.clone();
    let fact = |sequence, payload| {
        let mut fact = event(sequence, payload);
        fact.identity = AgentTurnRef::new("child", "own");
        fact
    };
    store
        .admit(
            &child,
            &own,
            vec![fact(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}))],
            &checkpoint(1),
        )
        .await
        .unwrap();
    let mut metrics = AgentRunMetrics::default();
    metrics.usage.total_tokens = 7;
    store
        .append(
            &child,
            vec![
                fact(2, AgentEventPayload::MessageCompleted(message)),
                fact(
                    3,
                    AgentEventPayload::TurnCompleted(talos_agent_api::AgentTurnCompleted {
                        stop_reason: talos_agent_api::AgentStopReason::EndTurn,
                    }),
                ),
            ],
            &checkpoint(3),
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics,
            }),
        )
        .await
        .unwrap();
    let statistics = child_statistics(&store).await;
    assert_eq!(statistics.message_count, 4);
    assert_eq!(statistics.tokens.unwrap().total_tokens, 7);
    let charges: Vec<(String, i64)> =
        sqlx::query_as("SELECT session_id,total_tokens FROM turn_usage ORDER BY total_tokens")
            .fetch_all(&store.pool)
            .await
            .unwrap();
    assert_eq!(charges, vec![("child".into(), 7), ("session".into(), 1000)]);
}

#[tokio::test]
async fn handoff_restores_failed_fork_boundary_without_charging_inherited_history() {
    let (_directory, store, _child, cutoff) = fork_at_failed_turn().await;
    // Older Worker journals retain the copied prefix; the Server held its cutoff.
    sqlx::query("UPDATE execution_sessions SET forked_at_turn_id=NULL WHERE session_id='child'")
        .execute(&store.pool)
        .await
        .unwrap();
    let batch = agent_protocol::HandoffBatch {
        receipt: "failed-fork".into(),
        kind: "execution_authority".into(),
        resource_id: "child".into(),
        payload: serde_json::json!({"user":"alice","agent":"agent","generation":0,
            "fork":cutoff,"delivered":cutoff,"pending":[{"generation":0,"offset":3,"turn":"turn"}],"messages":[]})
        .to_string(),
    };
    for _ in 0..2 {
        store.import_handoff("alice", batch.clone()).await.unwrap();
    }
    let boundary: Option<String> = sqlx::query_scalar(
        "SELECT forked_at_turn_id FROM execution_sessions WHERE session_id='child'",
    )
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert_eq!(boundary.as_deref(), Some("failed"));
    assert_eq!(
        child_statistics(&store).await.tokens.unwrap().total_tokens,
        0
    );
    let charged: i64 = sqlx::query_scalar("SELECT SUM(total_tokens) FROM turn_usage")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(charged, 1000);
}
