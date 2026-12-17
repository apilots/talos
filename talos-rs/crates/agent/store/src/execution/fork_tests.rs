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

#[tokio::test]
async fn fork_preserves_delivery_input_attribution_without_copying_deliveries() {
    use agent_protocol::{AgentContext, AgentExecutionCommand, AgentRunIntent, AgentRunParams};
    use talos_agent_api::{
        AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus, AgentUserContent,
    };
    use talos_types::{ModelRef, ModelSelection, SessionTreeIdentity};

    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    let source = session();
    let target = AgentSessionContext {
        definition: None,
        session_id: "child-delivery".into(),
        ..source.clone()
    };

    // Seed primary session so a real delivery reservation can target `source`.
    let seed_cmd = AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            delivery_input: None,
            context: AgentContext {
                tree_identity: SessionTreeIdentity::Primary,
                history_cursor: None,
                session: source.clone(),
                turn_id: "seed-turn".into(),
                project_id: None,
                working_directory: None,
                environment: None,
                model: None,
                model_selection: ModelSelection::without_reasoning(ModelRef {
                    provider: "test".into(),
                    id: "model".into(),
                }),
                permission_mode: None,
            },
            input: AgentMessage {
                message_id: "seed-msg".into(),
                turn_id: "seed-turn".into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![],
                created_at: 1,
                completed_at: Some(1),
            },
            intent: AgentRunIntent::Start,
        }),
    };
    let mut seed_started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    seed_started.identity = AgentTurnRef::new(&source.session_id, "seed-turn");
    store
        .admit(&source, &seed_cmd, vec![seed_started], &checkpoint(1))
        .await
        .unwrap();
    finish_turn(&store, &source, "seed-turn", 2).await;

    let receipt = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: source.workspace.user_id.clone(),
                    client_request_id: "fork-client-1".into(),
                },
                target_session_id: source.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "hello fork delivery".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    let run_cmd = AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            delivery_input: Some(receipt.delivery_id.clone()),
            context: AgentContext {
                tree_identity: SessionTreeIdentity::Primary,
                history_cursor: None,
                session: source.clone(),
                turn_id: "turn".into(),
                project_id: None,
                working_directory: None,
                environment: None,
                model: None,
                model_selection: ModelSelection::without_reasoning(ModelRef {
                    provider: "test".into(),
                    id: "model".into(),
                }),
                permission_mode: None,
            },
            input: AgentMessage {
                message_id: receipt.delivery_id.clone(),
                turn_id: "turn".into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![AgentMessageBlock {
                    block_id: "block-fork".into(),
                    status: AgentMessageBlockStatus::Completed,
                    content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                        text: "hello fork delivery".into(),
                    }),
                    started_at: 1,
                    completed_at: Some(1),
                }],
                created_at: 1,
                completed_at: Some(1),
            },
            intent: AgentRunIntent::Start,
        }),
    };
    let AgentExecutionCommand::Run { params } = &run_cmd else {
        unreachable!()
    };
    let started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    let user_msg = event(2, AgentEventPayload::MessageCompleted(params.input.clone()));
    let mut ckpt = checkpoint(2);
    ckpt.messages.push(params.input.clone());
    store
        .admit(&source, &run_cmd, vec![started, user_msg], &ckpt)
        .await
        .unwrap();
    finish_turn(&store, &source, "turn", 3).await;

    store
        .fork_session_history(&source, &target, "turn", async { Ok(()) })
        .await
        .unwrap();

    let forked_turn = AgentTurnRef::new("child-delivery", "turn");
    assert_eq!(
        store.turn_delivery_input(&forked_turn).await.unwrap(),
        Some(receipt.delivery_id.clone())
    );
    assert_eq!(
        store.turn_automation_origin(&forked_turn).await.unwrap(),
        None
    );

    let forked_events = read_page(&store, &target, None, 10).await;
    let forked_delivery_facts: Vec<_> = forked_events
        .events
        .iter()
        .filter(|fact| fact.event.identity == forked_turn)
        .collect();
    assert_eq!(
        forked_delivery_facts[1].delivery_input.as_deref(),
        Some(receipt.delivery_id.as_str())
    );
    assert_eq!(forked_delivery_facts[0].delivery_input, None);
    assert_eq!(forked_delivery_facts[2].delivery_input, None);

    let delivery_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM session_deliveries WHERE target_session_id = ?")
            .bind(&target.session_id)
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(delivery_rows, 0);
}
