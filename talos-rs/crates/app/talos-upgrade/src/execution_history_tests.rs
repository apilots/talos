use super::*;
use agent_protocol::{
    AgentExecutionCommand, AgentExecutionSettlement, AgentInputParams, AgentRunCheckpoint,
    AgentSessionContext, AgentSessionEventsParams,
};
use sqlx::sqlite::SqlitePoolOptions;
use talos_agent_api::{
    AgentEventPayload, AgentMessage, AgentMessageRole, AgentMessageStatus, AgentRunMetrics,
    AgentTurnRef, AgentTurnStarted,
};
use talos_agent_store::WorkerExecutionStore;
use talos_error::ErrorCode;

fn session() -> AgentSessionContext {
    AgentSessionContext {
        definition: None,
        agent_id: "agent".into(),
        session_id: "session".into(),
        workspace: talos_config::EffectiveWorkspace {
            workspace_id: "workspace".into(),
            user_id: "alice".into(),
            root: "/tmp/workspace/alice".into(),
        },
    }
}
fn event(sequence: u64, payload: AgentEventPayload) -> AgentEvent {
    AgentEvent {
        identity: AgentTurnRef::new("session", "turn"),
        sequence,
        occurred_at: 1,
        payload,
    }
}
fn command() -> AgentExecutionCommand {
    AgentExecutionCommand::Input {
        params: Box::new(AgentInputParams {
            command: None,
            agent_id: "agent".into(),
            identity: AgentTurnRef::new("session", "turn"),
            input: AgentMessage {
                message_id: "message".into(),
                turn_id: "turn".into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![],
                created_at: 1,
                completed_at: Some(1),
            },
        }),
    }
}
fn checkpoint(sequence: u64) -> AgentRunCheckpoint {
    AgentRunCheckpoint {
        last_sequence: sequence,
        messages: vec![],
        metrics: AgentRunMetrics::default(),
    }
}

fn history_supplement() -> (
    talos_agent_api::trajectory::SessionHistorySupplement,
    talos_agent_api::trajectory::TrajectoryPayload,
) {
    use talos_agent_api::trajectory::{
        ClockRelation, ClockSegment, SessionHistorySupplement, TrajectoryPayload,
    };
    let mut supplement = SessionHistorySupplement {
        identity: AgentTurnRef::new("session", "turn"),
        clock_segments: vec![ClockSegment {
            segment_id: "clock".into(),
            source_node_id: "embedded".into(),
            started_at: 1,
            relation: ClockRelation::TurnStart,
            observed_through_offset_ms: 1.0,
        }],
        requests: vec![],
        tools: vec![],
        payloads: Default::default(),
    };
    let payload = TrajectoryPayload::Prompt {
        messages: vec![talos_agent_api::trajectory::SnapshotMessage {
            index: 0,
            role: talos_agent_api::trajectory::SnapshotRole::User,
            content: "unicode sample \u{4e2d}\u{6587}🙂".repeat(1024),
            reasoning: None,
            name: None,
            tool_call_id: None,
            tool_calls: None,
            attachments: None,
            cache_control: None,
            input_origin: None,
        }],
    };
    supplement.requests.push(
        talos_agent_api::trajectory::TrajectoryReadModelRequestResponse {
            identity: supplement.identity.clone(),
            request: talos_agent_api::trajectory::ModelRequestTrace {
                model_request_id: "request".into(),
                ordinal: 1,
                purpose: talos_agent_api::trajectory::ModelRequestPurpose::Working,
                connection_id: "main".into(),
                model_id: "model".into(),
                call_records: vec![],
            },
            prompt: Some(talos_agent_api::trajectory::PayloadRef {
                payload_id: "payload".into(),
                complete: Some(true),
            }),
            tools: None,
            parameters: None,
            outputs: vec![],
        },
    );
    supplement
        .payloads
        .insert("payload".into(), payload.clone());
    (supplement, payload)
}

#[tokio::test]
async fn version_two_upgrade_preserves_waiting_execution_and_command_replay() {
    use agent_protocol::{AgentCommandIdentity, AgentContext, AgentRunIntent, AgentRunParams};
    use talos_agent_api::{
        AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus, AgentPendingInput,
        AgentUserContent,
    };
    use talos_types::{
        PendingUserAction, QuestionAnswer, QuestionParams, UserActionParams, UserActionResponse,
        UserActionState,
    };

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("execution.sqlite");
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true)
                .foreign_keys(true),
        )
        .await
        .unwrap();
    let previous = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            MIGRATOR
                .iter()
                .filter(|migration| migration.version <= 2)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    previous.run(&pool).await.unwrap();
    let checksums: Vec<(i64, String)> = sqlx::query_as(
        "SELECT version, lower(hex(checksum)) FROM _sqlx_migrations ORDER BY version",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(checksums, vec![
        (1, "636c05db9edec445f35fd12c42047635cf44d919ec32d3284c3a8d1fae83802b3a34244685dc5c44593e49101e5d72d6".into()),
        (2, "183661fe375a2bc0b2721e7ae158ddc101ee0d5dd71de27a0ecfc56d22d5f2b22ddcab2b7f0e980d0da7761f6020135c".into()),
    ]);
    let AgentExecutionCommand::Input { params: input } = command() else {
        unreachable!()
    };
    let start = AgentRunParams {
        subagent_limit: None,
        command: Some(AgentCommandIdentity {
            command: talos_types::IdempotentCommand::TurnSubmission,
            idempotency_key: "start-key".into(),
            request_id: "start-request".into(),
        }),
        automation_origin: None,
        context: AgentContext {
            tree_identity: talos_types::SessionTreeIdentity::Primary,
            history_cursor: None,
            session: session(),
            turn_id: "turn".into(),
            project_id: None,
            working_directory: None,
            environment: None,
            model: Some(talos_types::ModelInfo::from_provider_model(
                "test",
                serde_json::from_value(serde_json::json!({"id":"model"})).unwrap(),
            )),
            model_selection: talos_types::ModelSelection::without_reasoning(
                talos_types::ModelRef {
                    provider: "test".into(),
                    id: "model".into(),
                },
            ),
            permission_mode: talos_types::UserPermissionMode::FullAccess,
        },
        input: input.input,
        intent: AgentRunIntent::Start,
    };
    let mut response = start.clone();
    response.intent = AgentRunIntent::RespondUserAction;
    response.command.as_mut().unwrap().command = talos_types::IdempotentCommand::TurnInput;
    response.command.as_mut().unwrap().idempotency_key = "answer-key".into();
    response.command.as_mut().unwrap().request_id = "answer-request".into();
    response.input.message_id = "answer-1".into();
    response.input.blocks = vec![AgentMessageBlock {
        block_id: "answer-block".into(),
        status: AgentMessageBlockStatus::Completed,
        content: AgentMessageBlockContent::UserContent(AgentUserContent::UserActionResponse {
            action_id: "action-1".into(),
            response: UserActionResponse::Question(QuestionAnswer::FreeForm {
                text: "Continue".into(),
            }),
        }),
        started_at: 1,
        completed_at: Some(1),
    }];
    let pending = |action_id: &str| AgentPendingInput::UserAction {
        action: PendingUserAction {
            action_id: action_id.into(),
            call_id: action_id.into(),
            item_id: None,
            state: UserActionState::Pending,
            params: UserActionParams::Question(QuestionParams {
                header: "Continue".into(),
                question: "How should I continue?".into(),
                options: vec![],
            }),
        },
    };
    let continuation = talos_agent_api::AgentContinuationRef {
        opaque_id: "provider-state".into(),
    };
    let settlement = AgentExecutionSettlement::WaitingForInput {
        metrics: AgentRunMetrics::default(),
    };
    let legacy_settlement = serde_json::json!({"type":"waitingForInput","continuation":continuation,"metrics":AgentRunMetrics::default()});
    let events = vec![
        event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {})),
        event(2, AgentEventPayload::WaitingForInput(pending("action-1"))),
        event(
            3,
            AgentEventPayload::MessageCompleted(response.input.clone()),
        ),
        event(4, AgentEventPayload::WaitingForInput(pending("action-2"))),
    ];
    let mut saved_checkpoint = checkpoint(4);
    saved_checkpoint.messages = vec![start.input.clone(), response.input.clone()];
    let (supplement, payload) = history_supplement();
    sqlx::query("INSERT INTO worker_sessions(session_id,binding_json,active_turn_id,memory_processed_until) VALUES ('session',?,'turn',8)")
        .bind(serde_json::to_string(&session()).unwrap()).execute(&pool).await.unwrap();
    for (offset, event) in (7_i64..).zip(&events) {
        sqlx::query("INSERT INTO worker_events(event_offset,session_id,generation,turn_id,sequence,event_json,settlement_json) VALUES (?,'session',0,'turn',?,?,?)")
            .bind(offset).bind(event.sequence as i64).bind(serde_json::to_string(event).unwrap())
            .bind(matches!(event.payload, AgentEventPayload::WaitingForInput(_)).then(|| legacy_settlement.to_string()))
            .execute(&pool).await.unwrap();
    }
    let start_command = AgentExecutionCommand::Run {
        params: Box::new(start.clone()),
    };
    let response_command = AgentExecutionCommand::Run {
        params: Box::new(response.clone()),
    };
    for (command, offset, continuation, input_id) in [
        (
            &start_command,
            7_i64,
            None,
            r#"{"type":"Product","command":"turn_submission","key":"start-key"}"#,
        ),
        (
            &response_command,
            9,
            Some(&continuation),
            r#"{"type":"Product","command":"turn_input","key":"answer-key"}"#,
        ),
    ] {
        let mut legacy = serde_json::to_value(command).unwrap();
        let params = legacy["params"].as_object_mut().unwrap();
        params.remove("intent");
        params.insert(
            "checkpoint".into(),
            serde_json::to_value(continuation.map(|_| checkpoint(2))).unwrap(),
        );
        params.insert(
            "continuation".into(),
            serde_json::to_value(continuation).unwrap(),
        );
        // Keep legacy key order distinct even when the ACP SDK enables serde_json/preserve_order.
        legacy.sort_all_objects();
        sqlx::query("INSERT INTO worker_admissions(session_id,generation,turn_id,input_id,request_json,first_offset,last_offset) VALUES ('session',0,'turn',?,?,?,?)")
            .bind(input_id).bind(legacy.to_string()).bind(offset).bind(offset).execute(&pool).await.unwrap();
    }
    sqlx::query("INSERT INTO worker_checkpoints VALUES ('session',0,'turn',?)")
        .bind(serde_json::to_string(&saved_checkpoint).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO worker_supplements VALUES ('session',0,'turn',?)")
        .bind(serde_json::to_string(&supplement).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let Err(error) = WorkerExecutionStore::open(&path).await else {
        panic!("The Store accepted an execution database that requires Upgrade.");
    };
    assert!(error.is_code(ErrorCode::InvalidRequest));

    run_worker_execution_upgrade(&path).await.unwrap();
    run_worker_execution_upgrade(&path).await.unwrap();
    let store = WorkerExecutionStore::open(&path).await.unwrap();
    let pool = SqlitePoolOptions::new()
        .connect_with(SqliteConnectOptions::new().filename(&path).read_only(true))
        .await
        .unwrap();
    let upgraded: Vec<(i64, String)> = sqlx::query_as("SELECT version, lower(hex(checksum)) FROM _sqlx_migrations WHERE version <= 2 ORDER BY version").fetch_all(&pool).await.unwrap();
    assert_eq!(upgraded, checksums);
    assert!(sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(&pool)
        .await
        .unwrap()
        .is_empty());
    let body_column: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('agent_events') WHERE name='event_json')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!body_column);
    let staging_tables: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('turn_log_upgrade','turn_checkpoint_upgrade')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(staging_tables, 0);
    let page = store
        .read_events(AgentSessionEventsParams {
            session: session(),
            after_cursor: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(
        page.events
            .iter()
            .map(|fact| fact.event.clone())
            .collect::<Vec<_>>(),
        events
    );
    assert_eq!(
        page.events
            .iter()
            .map(|fact| fact.cursor.offset)
            .collect::<Vec<_>>(),
        [7, 8, 9, 10]
    );
    assert_eq!(page.active_turn, Some(AgentTurnRef::new("session", "turn")));
    assert_eq!(
        store.checkpoint(&events[3].identity).await.unwrap(),
        Some(saved_checkpoint.clone())
    );
    assert_eq!(
        store.settlement(&events[3].identity).await.unwrap(),
        Some((events[3].clone(), settlement))
    );
    assert_eq!(
        store
            .waiting_continuation(&session(), &events[3].identity, 4)
            .await
            .unwrap(),
        continuation
    );
    assert!(!serde_json::to_string(&page)
        .unwrap()
        .contains("provider-state"));
    assert_eq!(store.memory_progress("session").await.unwrap(), 8);
    assert!(store.interrupted_executions().await.unwrap().is_empty());
    for (command, expected, source_offset) in [
        (&start_command, &events[0], 7_i64),
        (&response_command, &events[2], 9_i64),
    ] {
        assert_eq!(
            store
                .admission(&session(), &expected.identity, command)
                .await
                .unwrap(),
            Some(vec![expected.clone()])
        );
        let raw: String =
            sqlx::query_scalar("SELECT request_json FROM turn_admissions WHERE first_offset=?")
                .bind(source_offset)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_ne!(
            raw,
            serde_json::to_string(command).unwrap(),
            "migration JSON order must not become command identity"
        );
        assert_eq!(
            serde_json::from_str::<AgentExecutionCommand>(&raw).unwrap(),
            *command
        );
        assert!(store
            .admit(
                &session(),
                command,
                vec![expected.clone()],
                &saved_checkpoint
            )
            .await
            .unwrap_err()
            .is_code(ErrorCode::Conflict));
    }
    response.input.created_at += 1;
    let changed = AgentExecutionCommand::Run {
        params: Box::new(response.clone()),
    };
    assert!(store
        .admission(&session(), &events[3].identity, &changed)
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));
    assert!(store
        .admit(
            &session(),
            &changed,
            vec![events[2].clone()],
            &saved_checkpoint
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));

    response.input.message_id = "answer-2".into();
    response.command.as_mut().unwrap().idempotency_key = "next-answer-key".into();
    let AgentMessageBlockContent::UserContent(AgentUserContent::UserActionResponse {
        action_id,
        ..
    }) = &mut response.input.blocks[0].content
    else {
        unreachable!()
    };
    *action_id = "action-2".into();
    response.validate().unwrap();
    let resumed = event(
        5,
        AgentEventPayload::MessageCompleted(response.input.clone()),
    );
    saved_checkpoint.last_sequence = 5;
    saved_checkpoint.messages.push(response.input.clone());
    store
        .admit(
            &session(),
            &AgentExecutionCommand::Run {
                params: Box::new(response),
            },
            vec![resumed],
            &saved_checkpoint,
        )
        .await
        .unwrap();
    saved_checkpoint.last_sequence = 6;
    store
        .append(
            &session(),
            vec![event(
                6,
                AgentEventPayload::TurnCompleted(talos_agent_api::AgentTurnCompleted {
                    stop_reason: talos_agent_api::AgentStopReason::EndTurn,
                }),
            )],
            &saved_checkpoint,
            Some(AgentExecutionSettlement::Finished {
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
    let continued = store
        .read_events(AgentSessionEventsParams {
            session: session(),
            after_cursor: Some(page.next_cursor),
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(
        continued
            .events
            .iter()
            .map(|fact| fact.cursor.offset)
            .collect::<Vec<_>>(),
        [11, 12]
    );
    assert_eq!(
        continued.events[1]
            .history_supplement
            .as_ref()
            .unwrap()
            .requests,
        supplement.requests
    );
    let body = store
        .read_payload(agent_protocol::AgentExecutionPayloadParams {
            session: session(),
            identity: events[3].identity.clone(),
            payload_id: "payload".into(),
            offset: 0,
            limit: 256 * 1024,
        })
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<talos_agent_api::trajectory::TrajectoryPayload>(&body.data).unwrap(),
        payload
    );
    drop(store);
    let reopened = WorkerExecutionStore::open(&path).await.unwrap();
    assert_eq!(
        reopened
            .admission(&session(), &events[0].identity, &start_command)
            .await
            .unwrap(),
        Some(vec![events[0].clone()])
    );
    assert_eq!(reopened.memory_progress("session").await.unwrap(), 8);
}

#[tokio::test]
async fn failed_upgrade_preserves_legacy_data_without_staging_tables() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("execution.sqlite");
    let mut connection = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    let previous = Migrator {
        migrations: Cow::Owned(
            MIGRATOR
                .iter()
                .filter(|migration| migration.version < TURN_LOG_SCHEMA_VERSION)
                .cloned()
                .collect(),
        ),
        ..Migrator::DEFAULT
    };
    previous.run_direct(&mut connection).await.unwrap();
    sqlx::query("INSERT INTO sessions(session_id,binding_json) VALUES ('session','{}')")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("INSERT INTO agent_events(session_id,generation,turn_id,sequence,event_json) VALUES ('session',0,'turn',1,'invalid')")
        .execute(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();

    assert!(run_worker_execution_upgrade(&path).await.is_err());

    let mut connection = SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(&path).read_only(true),
    )
    .await
    .unwrap();
    let body: String = sqlx::query_scalar("SELECT event_json FROM agent_events")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(body, "invalid");
    let staging_tables: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('turn_log_upgrade','turn_checkpoint_upgrade')",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(staging_tables, 0);
}
