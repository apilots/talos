use super::*;

#[tokio::test]
async fn fork_reads_its_own_committed_prefix_after_the_parent_is_retired() {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    let source = session();
    let target = AgentSessionContext {
        session_id: "child".into(),
        ..source.clone()
    };
    admit(&store).await;
    let terminal = event(
        2,
        AgentEventPayload::TurnCompleted(talos_agent_api::AgentTurnCompleted {
            stop_reason: talos_agent_api::AgentStopReason::EndTurn,
        }),
    );
    store
        .append(
            &source,
            vec![terminal],
            &checkpoint(2),
            Some(AgentExecutionSettlement::Finished {
                execution_model: None,
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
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
    started.sequence = 2;
    started.payload = AgentEventPayload::TurnCompleted(talos_agent_api::AgentTurnCompleted {
        stop_reason: talos_agent_api::AgentStopReason::EndTurn,
    });
    store
        .append(
            &source,
            vec![started],
            &checkpoint(2),
            Some(AgentExecutionSettlement::Finished {
                execution_model: None,
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();

    store
        .fork_session_history(&source, &target, "turn")
        .await
        .unwrap();
    store.retire(&source).await.unwrap();
    store
        .fork_session_history(&source, &target, "turn")
        .await
        .unwrap();
    let result = store
        .read_events(AgentSessionEventsParams {
            session: target.clone(),
            after_cursor: None,
            limit: 10,
        })
        .await
        .unwrap();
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
