use super::*;
use crate::migration::{run_migrations, test_migrations_dir};
use crate::session::{AgentExecutionStore, SessionStore, SessionTreeIdentity};
use crate::sqlite_helpers::file_backed_session_store;
use crate::test_support::test_session_record;
use std::sync::Arc;
use talos_agent_api::{
    AgentEvent, AgentMessage, AgentMessageRole, AgentMessageStatus, AgentRunMetrics,
    AgentStopReason, AgentTurnCompleted, AgentTurnRef, AgentTurnStarted,
};
use talos_storage::{SqliteStorage, Storage};

async fn store() -> (DatabaseSessionStore, tempfile::TempDir) {
    let (store, _, directory) =
        file_backed_session_store("projection.db", &test_session_record("session-1")).await;
    (store, directory)
}

fn fact(offset: i64, sequence: u64, payload: AgentEventPayload) -> AgentCommittedEvent {
    let settlement = payload
        .is_terminal()
        .then(|| AgentExecutionSettlement::Finished {
            missing_registration: None,
            memory_usage: vec![],
            metrics: AgentRunMetrics::default(),
        });
    AgentCommittedEvent {
        execution_purpose: agent_protocol::AgentExecutionPurpose::Turn,
        history_supplement: None,
        cursor: AgentSessionEventCursor {
            session_id: "session-1".into(),
            generation: 0,
            offset,
        },
        event: AgentEvent {
            identity: AgentTurnRef::new("session-1", "turn-1"),
            sequence,
            occurred_at: 10,
            payload,
        },
        settlement,
        automation_input: None,
        delivery_input: None,
        command: None,
        execution_model: None,
    }
}
fn admission() -> Vec<AgentCommittedEvent> {
    vec![
        fact(4, 1, AgentEventPayload::TurnStarted(AgentTurnStarted {})),
        fact(
            9,
            2,
            AgentEventPayload::MessageCompleted(AgentMessage {
                message_id: "message-1".into(),
                turn_id: "turn-1".into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![],
                created_at: 10,
                completed_at: Some(10),
            }),
        ),
    ]
}
fn waiting_fact(metrics: AgentRunMetrics) -> AgentCommittedEvent {
    let mut waiting = fact(
        14,
        3,
        AgentEventPayload::WaitingForInput(talos_agent_api::AgentPendingInput::Message {
            action_id: "action-1".into(),
            prompt: "Continue?".into(),
        }),
    );
    waiting.settlement = Some(AgentExecutionSettlement::WaitingForInput { metrics });
    waiting
}

fn completed() -> Vec<AgentCommittedEvent> {
    let mut events = admission();
    events.push(fact(
        14,
        3,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    ));
    events
}

fn params(events: Vec<AgentCommittedEvent>) -> WorkerProjectionParams {
    WorkerProjectionParams {
        execution_node_id: "embedded".into(),
        session_id: "session-1".into(),
        after_cursor: None,
        page: AgentSessionEventsResult {
            next_cursor: events.last().unwrap().cursor.clone(),
            events,
            has_more: false,
            active_turn: None,
        },
    }
}
#[tokio::test]
async fn cursor_and_facts_commit_together_and_replay_deduplicates() {
    let (s, _dir) = store().await;
    let first = s.project_worker_events(params(admission())).await.unwrap();
    assert_eq!(first.events.len(), 2);
    assert_eq!(first.cursor.offset, 9);
    assert_eq!(
        first.active_turn.unwrap().initial_message_id.as_deref(),
        Some("message-1")
    );
    assert!(s
        .project_worker_events(params(admission()))
        .await
        .unwrap()
        .events
        .is_empty());
    assert_eq!(
        s.worker_event_cursor("session-1")
            .await
            .unwrap()
            .unwrap()
            .offset,
        9
    );
}
#[tokio::test]
async fn invalid_tail_rolls_back_admission_and_cursor() {
    let (s, _dir) = store().await;
    let mut events = admission();
    events.push(fact(
        15,
        4,
        AgentEventPayload::MetricsUpdated(AgentRunMetrics::default()),
    ));
    assert!(s.project_worker_events(params(events)).await.is_err());
    assert!(s.worker_event_cursor("session-1").await.unwrap().is_none());
    assert!(s
        .get_agent_active_turn("session-1")
        .await
        .unwrap()
        .is_none());
    assert!(s
        .list_agent_turn_events(&AgentTurnRef::new("session-1", "turn-1"), 10)
        .await
        .unwrap()
        .is_empty());
}
#[tokio::test]
async fn changed_source_fact_is_rejected_without_advancing_cursor() {
    let (s, _dir) = store().await;
    s.project_worker_events(params(admission())).await.unwrap();
    let mut changed = admission();
    changed[1].event.occurred_at = 11;
    assert!(s.project_worker_events(params(changed)).await.is_err());
    assert_eq!(
        s.worker_event_cursor("session-1")
            .await
            .unwrap()
            .unwrap()
            .offset,
        9
    );
}
#[tokio::test]
async fn terminal_settlement_is_recoverable_until_applied() {
    let (s, _dir) = store().await;
    let events = completed();
    s.project_worker_events(params(events.clone()))
        .await
        .unwrap();
    assert!(s
        .get_agent_active_turn("session-1")
        .await
        .unwrap()
        .is_none());
    let pending = s.pending_worker_settlements("session-1").await.unwrap();
    assert_eq!(pending.len(), 1);
    s.complete_worker_settlement(&pending[0].cursor)
        .await
        .unwrap();
    s.project_worker_events(params(events)).await.unwrap();
    assert!(s
        .pending_worker_settlements("session-1")
        .await
        .unwrap()
        .is_empty());
}
#[tokio::test]
async fn stale_generation_cannot_restore_cleared_history() {
    let (s, _dir) = store().await;
    s.clear_session_history("session-1", 20).await.unwrap();
    assert!(s.project_worker_events(params(admission())).await.is_err());
    assert!(s.worker_event_cursor("session-1").await.unwrap().is_none());
}
#[tokio::test]
async fn another_worker_cannot_project_into_bound_session() {
    let (s, _dir) = store().await;
    let mut p = params(admission());
    p.execution_node_id = "foreign-worker".into();
    assert!(s.project_worker_events(p).await.is_err());
    assert!(s.worker_event_cursor("session-1").await.unwrap().is_none());
}

#[tokio::test]
async fn clearing_resets_projection_source_and_keeps_old_settlements_hidden() {
    let (s, _dir) = store().await;
    let old = completed();
    s.project_worker_events(params(old)).await.unwrap();
    let receipt = s.pending_worker_settlements("session-1").await.unwrap();
    s.complete_worker_settlement(&receipt[0].cursor)
        .await
        .unwrap();
    s.clear_session_history("session-1", 20).await.unwrap();
    assert!(s
        .pending_worker_settlements("session-1")
        .await
        .unwrap()
        .is_empty());
    let mut new = admission();
    for f in &mut new {
        f.cursor.generation = 1;
        f.event.identity.turn_id = "turn-2".into();
        if let AgentEventPayload::MessageCompleted(m) = &mut f.event.payload {
            m.turn_id = "turn-2".into();
        }
    }
    let commit = s.project_worker_events(params(new)).await.unwrap();
    assert_eq!(commit.cursor.generation, 1);
    assert_eq!(commit.events.len(), 2);
}

#[tokio::test]
async fn destructive_store_operations_retain_unapplied_settlements() {
    enum Operation {
        Clear,
        Delete,
        DeleteTree,
    }
    for operation in [Operation::Clear, Operation::Delete, Operation::DeleteTree] {
        let (s, _dir) = store().await;
        let events = completed();
        s.project_worker_events(params(events)).await.unwrap();
        let before = s.pending_worker_settlements("session-1").await.unwrap();
        assert_eq!(before.len(), 1);
        let error = match operation {
            Operation::Clear => s.clear_session_history("session-1", 20).await,
            Operation::Delete => s.delete_session_record("session-1").await,
            Operation::DeleteTree => s.delete_session_tree("session-1").await,
        }
        .unwrap_err();
        assert!(error.is_code(ErrorCode::Conflict));
        assert!(s.get_session_record("session-1").await.unwrap().is_some());
        let retained = s.pending_worker_settlements("session-1").await.unwrap();
        assert_eq!(retained.len(), 1);
        assert_eq!(retained[0].cursor, before[0].cursor);
        s.complete_worker_settlement(&retained[0].cursor)
            .await
            .unwrap();
        assert!(match operation {
            Operation::Clear => s.clear_session_history("session-1", 20).await,
            Operation::Delete => s.delete_session_record("session-1").await,
            Operation::DeleteTree => s.delete_session_tree("session-1").await,
        }
        .unwrap());
    }
}

#[tokio::test]
async fn deleting_a_tree_preserves_a_descendants_pending_settlement() {
    let (s, _dir) = store().await;
    let mut child = test_session_record("session-1");
    child.id = "child".into();
    child.tree_identity = SessionTreeIdentity::Subagent {
        parent: AgentTurnRef::new("session-1", "parent-turn"),
        tree_root_session_id: "session-1".into(),
        path: "/root/child".parse().unwrap(),
    };
    s.insert_session_record(&child).await.unwrap();
    let mut events = completed();
    for event in &mut events {
        event.cursor.session_id = child.id.clone();
        event.event.identity.session_id = child.id.clone();
    }
    let mut projection = params(events);
    projection.session_id = child.id.clone();
    s.project_worker_events(projection).await.unwrap();
    assert!(s
        .delete_session_tree("session-1")
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    for id in ["session-1", "child"] {
        assert!(s.get_session_record(id).await.unwrap().is_some());
    }
    let receipt = s.pending_worker_settlements("child").await.unwrap();
    assert_eq!(receipt.len(), 1);
    s.complete_worker_settlement(&receipt[0].cursor)
        .await
        .unwrap();
    assert!(s.delete_session_tree("session-1").await.unwrap());
}

#[tokio::test]
async fn terminal_trajectory_metadata_commits_with_cursor_and_replays_once() {
    use talos_agent_api::trajectory::{ClockRelation, ClockSegment, SessionHistorySupplement};
    let (s, _dir) = store().await;
    let mut events = admission();
    let mut terminal = fact(
        14,
        3,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    let supplement = SessionHistorySupplement {
        identity: terminal.event.identity.clone(),
        clock_segments: vec![ClockSegment {
            segment_id: "execution-clock".into(),
            source_node_id: "embedded".into(),
            started_at: 10,
            relation: ClockRelation::TurnStart,
            observed_through_offset_ms: 25.0,
        }],
        requests: vec![],
        tools: vec![],
        payloads: Default::default(),
    };
    terminal.history_supplement = Some(supplement.clone());
    events.push(terminal);
    s.project_worker_events(params(events.clone()))
        .await
        .unwrap();
    s.project_worker_events(params(events)).await.unwrap();
    assert_eq!(
        s.read_terminal_history_supplement(&supplement.identity)
            .await
            .unwrap(),
        Some(supplement)
    );
    assert_eq!(
        s.worker_event_cursor("session-1")
            .await
            .unwrap()
            .unwrap()
            .offset,
        14
    );
}

#[tokio::test]
async fn foreign_trajectory_metadata_rolls_back_the_whole_page() {
    use talos_agent_api::trajectory::SessionHistorySupplement;
    let (s, _dir) = store().await;
    let mut events = admission();
    let mut terminal = fact(
        14,
        3,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    terminal.history_supplement = Some(SessionHistorySupplement {
        identity: AgentTurnRef::new("foreign-session", "turn-1"),
        clock_segments: vec![],
        requests: vec![],
        tools: vec![],
        payloads: Default::default(),
    });
    events.push(terminal);
    assert!(s.project_worker_events(params(events)).await.is_err());
    assert!(s.worker_event_cursor("session-1").await.unwrap().is_none());
    assert!(s
        .list_agent_turn_events(&AgentTurnRef::new("session-1", "turn-1"), 10)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn compaction_usage_and_original_purpose_project_once_without_counting_a_turn() {
    let (s, _dir) = store().await;
    let mut started = fact(4, 1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.execution_purpose = agent_protocol::AgentExecutionPurpose::Compaction;
    let mut terminal = fact(
        9,
        2,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    terminal.execution_purpose = agent_protocol::AgentExecutionPurpose::Compaction;
    let Some(AgentExecutionSettlement::Finished { metrics, .. }) = &mut terminal.settlement else {
        panic!("Terminal fixture has no settlement")
    };
    metrics.usage = talos_types::TokenUsage {
        total_tokens: 23,
        ..Default::default()
    };
    let events = vec![started, terminal];
    s.project_worker_events(params(events.clone()))
        .await
        .unwrap();
    s.project_worker_events(params(events)).await.unwrap();
    let session = s.get_session_record("session-1").await.unwrap().unwrap();
    assert_eq!(session.usage.tokens.total_tokens, 23);
    assert_eq!(session.message_count, 0);
    assert_eq!(session.latest_turn_seq, 0);
    assert_eq!(
        s.pending_worker_settlements("session-1").await.unwrap()[0].execution_purpose,
        agent_protocol::AgentExecutionPurpose::Compaction
    );
}

#[path = "worker_settlement_notice_tests.rs"]
mod notice_tests;

#[path = "worker_title_tests.rs"]
mod worker_title_tests;

#[path = "worker_projection_read_tests.rs"]
mod read_tests;

#[tokio::test]
async fn private_reference_upgrade_preserves_receipts_and_accepts_canonical_overlap() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(
        SqliteStorage::new_with_max_connections(dir.path().join("legacy.db").to_str().unwrap(), 1)
            .await
            .unwrap(),
    );
    crate::sqlite_helpers::migrate_before(db.pool(), 202611280007).await;
    let s = DatabaseSessionStore::new(db.clone()).await.unwrap();
    s.insert_session_record(&test_session_record("session-1"))
        .await
        .unwrap();
    let mut events = admission();
    events.push(waiting_fact(AgentRunMetrics::default()));
    let command = agent_protocol::AgentCommandIdentity {
        command: talos_types::IdempotentCommand::TurnSubmission,
        idempotency_key: "stable".into(),
        request_id: "request-1".into(),
    };
    let model = talos_types::ModelRef {
        provider: "provider".into(),
        id: "model".into(),
    };
    events[1].command = Some(command.clone());
    events[1].execution_model = Some(model.clone());
    let mut tx = db.begin_transaction().await.unwrap();
    for fact in &events {
        let record = write_event(tx.as_mut(), &fact.event, None).await.unwrap();
        let legacy = fact
            .settlement
            .as_ref()
            .map(|settlement| {
                let mut json = serde_json::to_value(settlement).unwrap();
                json["continuation"] = serde_json::json!({"opaqueId":"legacy-provider-secret"});
                json.to_string()
            })
            .unwrap_or_else(|| "null".into());
        let mut legacy_envelope = serde_json::to_value(fact).unwrap();
        legacy_envelope["settlement"] = serde_json::from_str(&legacy).unwrap();
        let fingerprint = if fact.settlement.is_some() {
            format!(
                "{:x}",
                Sha256::digest(serde_json::to_string(&legacy_envelope).unwrap().as_bytes())
            )
        } else {
            format!(
                "{:x}",
                Sha256::digest(serde_json::to_string(fact).unwrap().as_bytes())
            )
        };
        tx.execute("INSERT INTO worker_event_projection(session_id,history_generation,worker_offset,product_event_seq,event_fingerprint,settlement_json,command_json,execution_model_json,execution_purpose) VALUES ('session-1',0,?,?,?,?,?,?,?)", &[&fact.cursor.offset.to_string(), &record.event_seq.to_string(), &fingerprint, &legacy, &serde_json::to_string(&fact.command).unwrap(), &serde_json::to_string(&fact.execution_model).unwrap(), &serde_json::to_string(&fact.execution_purpose).unwrap()]).await.unwrap();
    }
    tx.execute(
        "INSERT INTO worker_projection_cursors VALUES ('session-1','embedded',0,14)",
        &[],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    run_migrations(db.pool(), &test_migrations_dir())
        .await
        .unwrap();
    // Restart at the migration boundary so cached SELECT metadata uses the new schema.
    drop(s);
    db.pool().close().await;
    drop(db);
    let db = Arc::new(
        SqliteStorage::new_with_max_connections(dir.path().join("legacy.db").to_str().unwrap(), 1)
            .await
            .unwrap(),
    );
    let s = DatabaseSessionStore::new(db.clone()).await.unwrap();
    let commit = s
        .project_worker_events(params(events.clone()))
        .await
        .unwrap();
    assert!(commit.events.is_empty());
    assert_eq!(commit.cursor, events.last().unwrap().cursor);
    let pending = s.pending_worker_settlements("session-1").await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].settlement, events[2].settlement.clone().unwrap());
    assert_eq!(pending[0].command, Some(command));
    assert_eq!(pending[0].execution_model, Some(model));
    let scalar_str = |sql| sqlx::query_scalar::<_, String>(sql).fetch_one(db.pool());
    let scalar_i64 = |sql| sqlx::query_scalar::<_, i64>(sql).fetch_one(db.pool());
    let receipt =
        scalar_str("SELECT settlement_json FROM worker_event_projection WHERE worker_offset=14")
            .await
            .unwrap();
    assert!(!receipt.contains("continuation") && !receipt.contains("legacy-provider-secret"));
    assert_eq!(
        scalar_i64("SELECT COUNT(*) FROM sqlite_master WHERE name='agent_continuation_bindings'")
            .await
            .unwrap(),
        0
    );
    s.complete_worker_settlement(&pending[0].cursor)
        .await
        .unwrap();
    assert!(s.delete_session_record("session-1").await.unwrap());
    assert_eq!(
        scalar_i64("SELECT COUNT(*) FROM visible_agent_events WHERE session_id='session-1'")
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn overlap_rejects_changed_business_metadata_and_optional_provenance() {
    use talos_agent_api::trajectory::SessionHistorySupplement;
    let (s, _dir) = store().await;
    let mut events = admission();
    events[1].command = Some(agent_protocol::AgentCommandIdentity {
        command: talos_types::IdempotentCommand::TurnSubmission,
        idempotency_key: "stable".into(),
        request_id: "request-1".into(),
    });
    events[1].execution_model = Some(talos_types::ModelRef {
        provider: "provider".into(),
        id: "model".into(),
    });
    events[1].automation_input = Some(talos_types::AutomationInputOrigin {
        message_id: "message-1".into(),
        origin: talos_types::AutomationTurnOrigin::Goal {
            goal_id: "goal-1".into(),
            objective_revision: 1,
        },
    });
    let mut terminal = fact(
        14,
        3,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    terminal.history_supplement = Some(SessionHistorySupplement {
        identity: terminal.event.identity.clone(),
        clock_segments: vec![],
        requests: vec![],
        tools: vec![],
        payloads: Default::default(),
    });
    events.push(terminal);
    s.project_worker_events(params(events.clone()))
        .await
        .unwrap();
    assert!(s
        .project_worker_events(params(events.clone()))
        .await
        .unwrap()
        .events
        .is_empty());
    for variant in 0..10 {
        let mut changed = events.clone();
        match variant {
            0 => changed[1].command.as_mut().unwrap().request_id = "changed".into(),
            1 => changed[1].execution_model.as_mut().unwrap().id = "changed".into(),
            2 => changed[2].execution_purpose = agent_protocol::AgentExecutionPurpose::Compaction,
            3 => changed[2].history_supplement = None,
            4 => changed[1].automation_input = None,
            5 => changed[0].automation_input = events[1].automation_input.clone(),
            6 => changed[1].automation_input.as_mut().unwrap().message_id = "changed".into(),
            7 => changed[0].event.identity.turn_id = "changed".into(),
            8 => changed[2].event.occurred_at += 1,
            9 => {
                let Some(AgentExecutionSettlement::Finished {
                    metrics,
                    memory_usage,
                    ..
                }) = &mut changed[2].settlement
                else {
                    unreachable!()
                };
                metrics.usage.total_tokens = 99;
                memory_usage.push(agent_protocol::AgentMemoryModelUsage {
                    request_id: "memory".into(),
                    model_ref: talos_types::ModelRef {
                        provider: "provider".into(),
                        id: "memory".into(),
                    },
                    usage: talos_types::TokenUsage::default(),
                    completed_at: 10,
                    timezone: "UTC".into(),
                });
            }
            _ => unreachable!(),
        }
        assert!(
            s.project_worker_events(params(changed))
                .await
                .unwrap_err()
                .is_code(ErrorCode::Conflict),
            "variant {variant}"
        );
    }
    assert_eq!(
        s.worker_event_cursor("session-1").await.unwrap(),
        Some(events[2].cursor.clone())
    );
    assert_eq!(
        s.list_agent_turn_events(&events[0].event.identity, 10)
            .await
            .unwrap()
            .len(),
        3
    );
    assert!(s
        .project_worker_events(params(events))
        .await
        .unwrap()
        .events
        .is_empty());
}

#[tokio::test]
async fn product_goal_binding_does_not_change_the_original_worker_provenance() {
    use crate::automation::goal_loop::DatabaseAutomationStore;
    use talos_types::AutomationTurnOrigin;
    let (s, _dir) = store().await;
    let events = admission();
    s.project_worker_events(params(events.clone()))
        .await
        .unwrap();
    let goal = test_goal("goal-1", "Finish", None);
    let automation = DatabaseAutomationStore::new(s.storage.clone());
    automation
        .create_goal(&goal, Some(&events[0].event.identity))
        .await
        .unwrap();
    let origin = AutomationTurnOrigin::Goal {
        goal_id: goal.id.clone(),
        objective_revision: goal.objective_revision,
    };
    assert_eq!(
        automation.origin(&events[0].event.identity).await.unwrap(),
        Some(origin.clone())
    );
    assert!(s
        .project_worker_events(params(events.clone()))
        .await
        .unwrap()
        .events
        .is_empty());
    let mut changed = events.clone();
    changed[1].automation_input = Some(talos_types::AutomationInputOrigin {
        message_id: "message-1".into(),
        origin,
    });
    assert!(s
        .project_worker_events(params(changed))
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert_eq!(
        s.worker_event_cursor("session-1").await.unwrap(),
        Some(events[1].cursor.clone())
    );
}

fn test_goal(id: &str, objective: &str, token_budget: Option<u64>) -> talos_types::SessionGoal {
    talos_types::SessionGoal {
        id: id.into(),
        session_id: "session-1".into(),
        objective: objective.into(),
        objective_revision: 1,
        status: talos_types::GoalStatus::Active,
        pause_reason: None,
        reason: None,
        token_budget,
        tokens_used: 0,
        latest_turn_id: None,
        completion_evidence: None,
        created_at: 1,
        updated_at: 1,
    }
}

fn test_loop(id: &str) -> talos_types::SessionLoop {
    talos_types::SessionLoop {
        id: id.into(),
        session_id: "session-1".into(),
        prompt: "Check progress".into(),
        schedule: talos_types::LoopSchedule::ModelDecided {},
        config_revision: 1,
        status: talos_types::LoopStatus::Active,
        stop_reason: None,
        reason: None,
        next_due_at: Some(100),
        latest_turn_id: None,
        created_at: 1,
        updated_at: 1,
    }
}

#[path = "worker_projection_rebuild_tests.rs"]
mod rebuild;

#[path = "agent_execution_query_tests.rs"]
mod query_tests;

#[tokio::test]
async fn delivery_input_projects_internal_identity_separately_and_rejects_misuse() {
    use crate::automation::goal_loop::DatabaseAutomationStore;
    let (s, _dir) = store().await;

    // 1. Old/no-origin Turn leaves delivery_input absent.
    let ordinary = completed();
    let ordinary_commit = s.project_worker_events(params(ordinary)).await.unwrap();
    assert!(ordinary_commit.delivery_message_ids.is_empty());
    s.complete_worker_settlement(&ordinary_commit.cursor)
        .await
        .unwrap();

    // 2. Delivery Turn projects internal delivery_input and marks delivery_message_ids.
    let mut delivery_started = fact(20, 1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    delivery_started.event.identity.turn_id = "turn-delivery".into();
    let mut delivery_msg = fact(
        25,
        2,
        AgentEventPayload::MessageCompleted(AgentMessage {
            message_id: "delivery-1".into(),
            turn_id: "turn-delivery".into(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: vec![],
            created_at: 10,
            completed_at: Some(10),
        }),
    );
    delivery_msg.event.identity.turn_id = "turn-delivery".into();
    delivery_msg.delivery_input = Some("delivery-1".into());
    let mut delivery_done = fact(
        30,
        3,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    delivery_done.event.identity.turn_id = "turn-delivery".into();
    let delivery_events = vec![delivery_started, delivery_msg.clone(), delivery_done];

    let mut page = params(delivery_events[..2].to_vec());
    page.after_cursor = Some(ordinary_commit.cursor.clone());
    let running_commit = s.project_worker_events(page).await.unwrap();
    assert!(running_commit.delivery_message_ids.contains("delivery-1"));

    let ordinary_turn = AgentTurnRef::new("session-1", "turn-1");
    let delivery_turn = AgentTurnRef::new("session-1", "turn-delivery");

    // Binding an automation origin onto an active delivery Turn fails with Conflict.
    let automation = DatabaseAutomationStore::new(s.storage.clone());
    assert!(automation
        .bind_origin(
            &delivery_turn,
            &talos_types::AutomationTurnOrigin::Goal {
                goal_id: "goal-1".into(),
                objective_revision: 1,
            },
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    let mut done_page = params(vec![delivery_events[2].clone()]);
    done_page.after_cursor = Some(running_commit.cursor);
    let delivery_commit = s.project_worker_events(done_page).await.unwrap();
    s.complete_worker_settlement(&delivery_commit.cursor)
        .await
        .unwrap();

    let ids = s
        .read_delivery_input_ids(&[ordinary_turn.clone(), delivery_turn.clone()])
        .await
        .unwrap();
    assert_eq!(ids, vec![(delivery_turn.clone(), "delivery-1".into())]);
    assert!(s
        .read_automation_input_origins(&[ordinary_turn, delivery_turn.clone()])
        .await
        .unwrap()
        .is_empty());

    // Replay of identical delivery facts succeeds; mutating delivery_input fails with Conflict.
    let mut replay_page = params(delivery_events.clone());
    replay_page.after_cursor = Some(ordinary_commit.cursor.clone());
    assert!(s
        .project_worker_events(replay_page)
        .await
        .unwrap()
        .events
        .is_empty());

    for variant in 0..5 {
        let mut bad = delivery_events.clone();
        match variant {
            0 => bad[1].delivery_input = None,
            1 => bad[1].delivery_input = Some("delivery-changed".into()),
            2 => {
                bad[1].automation_input = Some(talos_types::AutomationInputOrigin {
                    message_id: "delivery-1".into(),
                    origin: talos_types::AutomationTurnOrigin::Goal {
                        goal_id: "goal-1".into(),
                        objective_revision: 1,
                    },
                });
            }
            3 => bad[0].delivery_input = Some("delivery-1".into()),
            4 => bad[1].delivery_input = Some("  ".into()),
            _ => unreachable!(),
        }
        let mut bad_page = params(bad);
        bad_page.after_cursor = Some(ordinary_commit.cursor.clone());
        assert!(
            s.project_worker_events(bad_page)
                .await
                .unwrap_err()
                .is_code(ErrorCode::Conflict),
            "variant {variant}"
        );
    }

    // WaitingForInput carrying delivery_input is rejected.
    let mut bad_waiting = waiting_fact(AgentRunMetrics::default());
    bad_waiting.cursor.offset = 35;
    bad_waiting.event.identity.turn_id = "turn-waiting".into();
    bad_waiting.delivery_input = Some("delivery-wait".into());
    let mut waiting_page = params(vec![bad_waiting]);
    waiting_page.after_cursor = Some(delivery_commit.cursor);
    assert!(s
        .project_worker_events(waiting_page)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
}

#[tokio::test]
async fn fork_projection_restores_delivery_identity_without_completing_commands() {
    let (s, _dir) = store().await;
    let mut child = test_session_record("session-fork");
    s.insert_session_with_fork_boundary(&child, &child.user_id, 14)
        .await
        .unwrap();
    child.id = "session-fork".into();

    let mut events = completed();
    for event in &mut events {
        event.cursor.session_id = "session-fork".into();
        event.event.identity.session_id = "session-fork".into();
    }
    if let AgentEventPayload::MessageCompleted(msg) = &mut events[1].event.payload {
        msg.message_id = "delivery-fork".into();
    }
    events[1].delivery_input = Some("delivery-fork".into());
    events[1].command = Some(agent_protocol::AgentCommandIdentity {
        command: talos_types::IdempotentCommand::TurnSubmission,
        idempotency_key: "key-should-not-complete".into(),
        request_id: "req-1".into(),
    });
    s.reserve_command(crate::session::CommandReservation {
        session_id: "session-fork".into(),
        command: talos_types::IdempotentCommand::TurnSubmission,
        idempotency_key: "key-should-not-complete".into(),
        request_hash: "h".into(),
        request_id: "req-1".into(),
        turn_id: "turn-1".into(),
        message_id: "delivery-fork".into(),
        lease_id: "lease-1".into(),
        now: 1,
        lease_expires_at: 100_000,
        record_expires_at: None,
    })
    .await
    .unwrap();

    let mut page = params(events);
    page.session_id = "session-fork".into();
    s.project_worker_events(page).await.unwrap();

    let turn = AgentTurnRef::new("session-fork", "turn-1");
    assert_eq!(
        s.read_delivery_input_ids(std::slice::from_ref(&turn))
            .await
            .unwrap(),
        vec![(turn, "delivery-fork".into())]
    );
    // Imported fork projection must not settle pending product commands or leave unsettled settlements.
    assert!(s
        .pending_worker_settlements("session-fork")
        .await
        .unwrap()
        .is_empty());
    use crate::sqlite_helpers::StorageQueryExt;
    let status = s
        .storage
        .query_opt(
            "SELECT status FROM agent_command_idempotency WHERE session_id='session-fork' AND idempotency_key='key-should-not-complete'",
            &[],
        )
        .await
        .unwrap()
        .unwrap()
        .get_string("status");
    assert_eq!(status.as_deref(), Some("reserved"));
}

#[tokio::test]
async fn delivery_input_rejects_non_initial_sequence_in_projection_and_restore() {
    let (s, _dir) = store().await;

    // 1. Live projection: ordinary Turn (seq=1, seq=2) followed by seq=3 steer carrying delivery_input.
    let started = fact(5, 1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    let initial_msg = fact(
        10,
        2,
        AgentEventPayload::MessageCompleted(AgentMessage {
            message_id: "ordinary-msg-1".into(),
            turn_id: "turn-1".into(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: vec![],
            created_at: 10,
            completed_at: Some(10),
        }),
    );
    let mut steer_delivery = fact(
        15,
        3,
        AgentEventPayload::MessageCompleted(AgentMessage {
            message_id: "delivery-steer".into(),
            turn_id: "turn-1".into(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: vec![],
            created_at: 11,
            completed_at: Some(11),
        }),
    );
    steer_delivery.delivery_input = Some("delivery-steer".into());

    let err = s
        .project_worker_events(params(vec![
            started.clone(),
            initial_msg.clone(),
            steer_delivery.clone(),
        ]))
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::Conflict));

    // Projecting only the ordinary events leaves delivery_input absent; later steer delivery_input still fails.
    let commit = s
        .project_worker_events(params(vec![started.clone(), initial_msg.clone()]))
        .await
        .unwrap();
    let mut bad_steer_page = params(vec![steer_delivery.clone()]);
    bad_steer_page.after_cursor = Some(commit.cursor);
    let err = s.project_worker_events(bad_steer_page).await.unwrap_err();
    assert!(err.is_code(ErrorCode::Conflict));
    assert!(s
        .read_delivery_input_ids(&[AgentTurnRef::new("session-1", "turn-1")])
        .await
        .unwrap()
        .is_empty());

    // 2. Imported fork restore path: seq=3 carrying delivery_input is also rejected.
    let mut child = test_session_record("session-fork-seq");
    s.insert_session_with_fork_boundary(&child, &child.user_id, 20)
        .await
        .unwrap();
    child.id = "session-fork-seq".into();

    let mut fork_events = vec![started, initial_msg, steer_delivery];
    for ev in &mut fork_events {
        ev.cursor.session_id = "session-fork-seq".into();
        ev.event.identity.session_id = "session-fork-seq".into();
    }
    let mut fork_page = params(fork_events);
    fork_page.session_id = "session-fork-seq".into();
    let err = s.project_worker_events(fork_page).await.unwrap_err();
    assert!(err.is_code(ErrorCode::Conflict));
}

#[tokio::test]
async fn fork_projection_omits_imported_prefix_from_queue_ack_message_ids() {
    let (s, _dir) = store().await;
    let mut child = test_session_record("session-fork-ack");
    s.insert_session_with_fork_boundary(&child, &child.user_id, 25)
        .await
        .unwrap();
    child.id = "session-fork-ack".into();

    // Imported Turn 1 (ordinary) and Turn 2 (delivery) at offsets <= 25.
    let mut t1_s = fact(5, 1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    t1_s.event.identity = AgentTurnRef::new("session-fork-ack", "turn-imp-1");
    t1_s.cursor.session_id = "session-fork-ack".into();
    let mut t1_m = fact(
        10,
        2,
        AgentEventPayload::MessageCompleted(AgentMessage {
            message_id: "imported-ordinary".into(),
            turn_id: "turn-imp-1".into(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: vec![],
            created_at: 10,
            completed_at: Some(10),
        }),
    );
    t1_m.event.identity = t1_s.event.identity.clone();
    t1_m.cursor.session_id = "session-fork-ack".into();
    let mut t1_d = fact(
        15,
        3,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    t1_d.event.identity = t1_s.event.identity.clone();
    t1_d.cursor.session_id = "session-fork-ack".into();

    let mut t2_s = fact(18, 1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    t2_s.event.identity = AgentTurnRef::new("session-fork-ack", "turn-imp-2");
    t2_s.cursor.session_id = "session-fork-ack".into();
    let mut t2_m = fact(
        20,
        2,
        AgentEventPayload::MessageCompleted(AgentMessage {
            message_id: "imported-delivery".into(),
            turn_id: "turn-imp-2".into(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: vec![],
            created_at: 11,
            completed_at: Some(11),
        }),
    );
    t2_m.event.identity = t2_s.event.identity.clone();
    t2_m.cursor.session_id = "session-fork-ack".into();
    t2_m.delivery_input = Some("imported-delivery".into());
    let mut t2_d = fact(
        25,
        3,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    t2_d.event.identity = t2_s.event.identity.clone();
    t2_d.cursor.session_id = "session-fork-ack".into();

    let mut imported_page = params(vec![t1_s, t1_m, t1_d, t2_s, t2_m, t2_d]);
    imported_page.session_id = "session-fork-ack".into();
    let imported_commit = s.project_worker_events(imported_page).await.unwrap();
    assert!(
        imported_commit.queue_ack_message_ids.is_empty(),
        "imported fork prefix must never queue-ack any message: {:?}",
        imported_commit.queue_ack_message_ids
    );

    // Live Turn 3 (ordinary) and Turn 4 (delivery) after fork_cutoff = 25.
    let mut t3_s = fact(30, 1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    t3_s.event.identity = AgentTurnRef::new("session-fork-ack", "turn-live-3");
    t3_s.cursor.session_id = "session-fork-ack".into();
    let mut t3_m = fact(
        35,
        2,
        AgentEventPayload::MessageCompleted(AgentMessage {
            message_id: "live-ordinary".into(),
            turn_id: "turn-live-3".into(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: vec![],
            created_at: 12,
            completed_at: Some(12),
        }),
    );
    t3_m.event.identity = t3_s.event.identity.clone();
    t3_m.cursor.session_id = "session-fork-ack".into();
    let mut t3_d = fact(
        40,
        3,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    t3_d.event.identity = t3_s.event.identity.clone();
    t3_d.cursor.session_id = "session-fork-ack".into();

    let mut t4_s = fact(45, 1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    t4_s.event.identity = AgentTurnRef::new("session-fork-ack", "turn-live-4");
    t4_s.cursor.session_id = "session-fork-ack".into();
    let mut t4_m = fact(
        50,
        2,
        AgentEventPayload::MessageCompleted(AgentMessage {
            message_id: "live-delivery".into(),
            turn_id: "turn-live-4".into(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: vec![],
            created_at: 13,
            completed_at: Some(13),
        }),
    );
    t4_m.event.identity = t4_s.event.identity.clone();
    t4_m.cursor.session_id = "session-fork-ack".into();
    t4_m.delivery_input = Some("live-delivery".into());

    let mut live_page = params(vec![t3_s, t3_m, t3_d, t4_s, t4_m]);
    live_page.session_id = "session-fork-ack".into();
    live_page.after_cursor = Some(imported_commit.cursor);
    let live_commit = s.project_worker_events(live_page).await.unwrap();
    assert_eq!(live_commit.queue_ack_message_ids, vec!["live-ordinary"]);
}
