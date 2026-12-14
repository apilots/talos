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
