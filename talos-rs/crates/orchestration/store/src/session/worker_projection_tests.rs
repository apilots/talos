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
    assert_eq!(pending[0].usage, talos_types::TokenUsage::default());
    assert!(s.storage.query("SELECT 1 FROM worker_event_projection WHERE settlement_json IS NOT NULL OR execution_model_json IS NOT NULL", &[]).await.unwrap().is_empty());
    s.complete_worker_settlement(&pending[0].cursor)
        .await
        .unwrap();
    assert!(s.storage.query("SELECT 1 FROM worker_event_projection WHERE usage_json IS NOT NULL OR memory_usage_json IS NOT NULL OR registration_warning IS NOT NULL", &[]).await.unwrap().is_empty());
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
async fn trajectory_metadata_stays_on_worker_during_projection_replay_and_rebuild() {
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
        session_inputs: vec![talos_types::SessionHistoryInput {
            message_id: "message-1".into(),
            original_message_id: "original".into(),
            author: talos_types::SessionMessageAuthor::Agent,
            sender: talos_types::SessionMessageAuthor::User,
        }],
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
    s.project_worker_events(params(events.clone()))
        .await
        .unwrap();
    assert!(s
        .read_session_inputs(std::slice::from_ref(&supplement.identity))
        .await
        .unwrap()
        .is_empty());
    assert!(s
        .read_terminal_history_supplement(&supplement.identity)
        .await
        .unwrap()
        .is_none());
    let id = s
        .begin_worker_projection_rebuild(WorkerProjectionRebuildParams {
            session_id: "session-1".into(),
            execution_node_id: "embedded".into(),
            history_generation: 0,
        })
        .await
        .unwrap();
    s.stage_worker_projection_rebuild(&id, params(events.clone()))
        .await
        .unwrap();
    assert!(s.storage.query("SELECT 1 FROM worker_projection_rebuild_events WHERE fact_json LIKE '%execution-clock%' OR fact_json LIKE '%original%'", &[]).await.unwrap().is_empty());
    // A stored receipt cannot make a modified staged event valid.
    for (from, to) in [("turn-1", "tampered"), ("tampered", "turn-1")] {
        let mut tx = s.storage.begin_transaction().await.unwrap();
        tx.execute("UPDATE worker_projection_rebuild_events SET fact_json=replace(fact_json,?,?) WHERE request_id=? AND worker_offset=14", &[from, to, &id]).await.unwrap();
        tx.commit().await.unwrap();
        if to == "tampered" {
            assert!(s.finish_worker_projection_rebuild(&id).await.is_err());
        }
    }
    s.finish_worker_projection_rebuild(&id).await.unwrap();
    s.project_worker_events(params(events)).await.unwrap();
    assert!(s
        .storage
        .query(
            "SELECT 1 FROM agent_events WHERE execution_capture_json IS NOT NULL",
            &[]
        )
        .await
        .unwrap()
        .is_empty());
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
        session_inputs: vec![],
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
        // Seed the pre-cutover event representation, including the waiting prompt.
        tx.execute(
            "UPDATE agent_events SET payload_json=? WHERE event_seq=?",
            &[
                &serde_json::to_string(&fact.event.payload).unwrap(),
                &record.event_seq.to_string(),
            ],
        )
        .await
        .unwrap();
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
    let Some(AgentExecutionSettlement::WaitingForInput { metrics }) = &events[2].settlement else {
        panic!()
    };
    assert_eq!(pending[0].usage, metrics.usage);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM pragma_table_info('worker_event_projection') WHERE name='command_json'").fetch_one(db.pool()).await.unwrap(),0);
    assert_eq!(pending[0].execution_model, Some(model));
    let scalar_i64 = |sql| sqlx::query_scalar::<_, i64>(sql).fetch_one(db.pool());
    assert_eq!(scalar_i64("SELECT count(*) FROM worker_event_projection p JOIN agent_events e ON e.event_seq=p.product_event_seq WHERE p.worker_offset=14 AND p.settlement_json IS NULL AND e.payload_json='null'").await.unwrap(),1);
    assert!(s
        .project_worker_events(params(events))
        .await
        .unwrap()
        .events
        .is_empty());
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
        session_inputs: vec![],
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
