use super::*;
use agent_protocol::AgentSessionContext;
use std::num::NonZeroU32;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessage, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentMessageRole, AgentMessageStarted, AgentMessageStatus,
    AgentRunMetrics, AgentStopReason, AgentTurnCompleted, AgentTurnRef, AgentTurnStarted,
};
use talos_config::EffectiveWorkspace;
use talos_types::{AgentCaller, ModelRef, ModelSelection, SessionTreeIdentity};

use crate::execution::test_fixtures::{checkpoint, event};

#[path = "delivery_tests/admission_tests.rs"]
mod admission_tests;
#[path = "delivery_tests/chain_tests.rs"]
mod chain_tests;
#[path = "delivery_tests/forward_tests.rs"]
mod forward_tests;
#[path = "delivery_tests/reconciliation_tests.rs"]
mod reconciliation_tests;
#[path = "delivery_tests/reservation_tests.rs"]
mod reservation_tests;
#[path = "delivery_tests/scheduling_tests.rs"]
mod scheduling_tests;
#[path = "delivery_tests/scope_tests.rs"]
mod scope_tests;

async fn open_store() -> (tempfile::TempDir, WorkerExecutionStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
        .await
        .unwrap();
    (dir, store)
}

fn session_ctx(
    session_id: &str,
    user_id: &str,
    workspace_id: &str,
    agent_id: &str,
) -> AgentSessionContext {
    AgentSessionContext {
        definition: None,
        agent_id: agent_id.into(),
        session_id: session_id.into(),
        workspace: EffectiveWorkspace {
            workspace_id: workspace_id.into(),
            user_id: user_id.into(),
            root: "/tmp/worker".into(),
        },
    }
}

fn caller(session_id: &str, turn_id: &str, agent_id: &str) -> AgentCaller {
    AgentCaller {
        session_id: session_id.into(),
        turn_id: turn_id.into(),
        agent_id: agent_id.into(),
    }
}

async fn seed_run(
    store: &WorkerExecutionStore,
    session: &AgentSessionContext,
    turn_id: &str,
    tree_identity: SessionTreeIdentity,
    finish: bool,
) {
    use agent_protocol::{AgentContext, AgentExecutionCommand, AgentRunIntent, AgentRunParams};

    let cmd = AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            delivery_input: None,
            context: AgentContext {
                tree_identity,
                history_cursor: None,
                session: session.clone(),
                turn_id: turn_id.into(),
                project_id: Some("proj-1".into()),
                working_directory: None,
                environment: None,
                model: None,
                model_selection: ModelSelection::without_reasoning(ModelRef {
                    provider: "test".into(),
                    id: "test".into(),
                }),
                permission_mode: None,
            },
            input: AgentMessage {
                message_id: format!("seed-input-{turn_id}"),
                turn_id: turn_id.into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![],
                created_at: 1,
                completed_at: Some(1),
            },
            intent: AgentRunIntent::Start,
        }),
    };
    let mut started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.identity = AgentTurnRef::new(&session.session_id, turn_id);
    store
        .admit(session, &cmd, vec![started], &checkpoint(1))
        .await
        .unwrap();
    if finish {
        finish_turn(store, session, turn_id, 2, vec![]).await;
    }
}

async fn seed_primary(
    store: &WorkerExecutionStore,
    session_id: &str,
    agent_id: &str,
    turn_id: &str,
    finish: bool,
) -> AgentSessionContext {
    let ctx = session_ctx(session_id, "alice", "ws-1", agent_id);
    seed_run(store, &ctx, turn_id, SessionTreeIdentity::Primary, finish).await;
    ctx
}

async fn finish_turn(
    store: &WorkerExecutionStore,
    session: &AgentSessionContext,
    turn_id: &str,
    start_seq: u64,
    messages: Vec<AgentMessage>,
) {
    let identity = AgentTurnRef::new(&session.session_id, turn_id);
    let mut events = Vec::new();
    let mut seq = start_seq;
    for message in &messages {
        let mut started_msg = message.clone();
        started_msg.status = AgentMessageStatus::InProgress;
        started_msg.completed_at = None;
        started_msg.blocks.clear();
        events.push(AgentEvent {
            identity: identity.clone(),
            sequence: seq,
            occurred_at: 2,
            payload: AgentEventPayload::MessageStarted(AgentMessageStarted {
                message: started_msg,
            }),
        });
        seq += 1;
        events.push(AgentEvent {
            identity: identity.clone(),
            sequence: seq,
            occurred_at: 2,
            payload: AgentEventPayload::MessageCompleted(message.clone()),
        });
        seq += 1;
    }
    events.push(AgentEvent {
        identity,
        sequence: seq,
        occurred_at: 2,
        payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    });
    store
        .append(
            session,
            events,
            &agent_protocol::AgentRunCheckpoint {
                last_sequence: seq,
                messages,
                metrics: AgentRunMetrics::default(),
            },
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                memory_usage: vec![],
                metrics: AgentRunMetrics::default(),
            }),
        )
        .await
        .unwrap();
}

fn make_message(
    turn_id: &str,
    message_id: &str,
    role: AgentMessageRole,
    blocks: Vec<AgentMessageBlockContent>,
) -> AgentMessage {
    AgentMessage {
        message_id: message_id.into(),
        turn_id: turn_id.into(),
        role,
        status: AgentMessageStatus::Completed,
        blocks: blocks
            .into_iter()
            .enumerate()
            .map(|(idx, content)| AgentMessageBlock {
                block_id: format!("b-{idx}"),
                status: AgentMessageBlockStatus::Completed,
                content,
                started_at: 1,
                completed_at: Some(1),
            })
            .collect(),
        created_at: 1,
        completed_at: Some(1),
    }
}

fn client_text_req(
    user_id: &str,
    client_request_id: &str,
    target_session_id: &str,
    text: &str,
) -> WorkerDeliveryReservationRequest {
    WorkerDeliveryReservationRequest {
        requester: WorkerDeliveryRequester::Client {
            user_id: user_id.into(),
            client_request_id: client_request_id.into(),
        },
        target_session_id: target_session_id.into(),
        input: WorkerDeliveryInput::Text { text: text.into() },
        authorization_boundary: None,
    }
}

fn tool_text_req(
    user_id: &str,
    caller: AgentCaller,
    call_id: &str,
    causal_origin: WorkerDeliveryCausalOrigin,
    target_session_id: &str,
    text: &str,
) -> WorkerDeliveryReservationRequest {
    WorkerDeliveryReservationRequest {
        requester: WorkerDeliveryRequester::Tool {
            user_id: user_id.into(),
            caller,
            call_id: call_id.into(),
            causal_origin,
        },
        target_session_id: target_session_id.into(),
        input: WorkerDeliveryInput::Text { text: text.into() },
        authorization_boundary: None,
    }
}

fn forward_req(
    requester: WorkerDeliveryRequester,
    target_session_id: &str,
    source_session_id: &str,
    source_turn_id: &str,
    message_id: &str,
) -> WorkerDeliveryReservationRequest {
    WorkerDeliveryReservationRequest {
        requester,
        target_session_id: target_session_id.into(),
        input: WorkerDeliveryInput::Forward {
            source_turn: AgentTurnRef::new(source_session_id, source_turn_id),
            message_id: message_id.into(),
        },
        authorization_boundary: None,
    }
}

async fn admit_delivery_fixture(store: &WorkerExecutionStore, delivery_id: &str, turn_id: &str) {
    let mut tx = store.pool.begin().await.unwrap();
    let row = reconciliation::load_admission_row(&mut tx, delivery_id)
        .await
        .unwrap();
    // Chain fixtures seed the caller Turn first. Attach its synthetic origin
    // through the same native metadata projection as a real admission.
    sqlx::query("UPDATE turn_admissions SET request_json = json_set(request_json, '$.params.delivery_input', ?)
        WHERE session_id = ? AND generation = ? AND turn_id = ?")
        .bind(delivery_id).bind(&row.target_session_id).bind(row.target_generation).bind(turn_id)
        .execute(&mut *tx).await.unwrap();
    reconciliation::mark_admitted_in_tx(&mut tx, &row, turn_id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn reject_delivery_fixture(store: &WorkerExecutionStore, delivery_id: &str, reason: &str) {
    let mut tx = store.pool.begin().await.unwrap();
    let row = reconciliation::load_admission_row(&mut tx, delivery_id)
        .await
        .unwrap();
    reconciliation::mark_rejected_in_tx(&mut tx, &row, reason)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn total_delivery_rows(store: &WorkerExecutionStore) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM session_deliveries")
        .fetch_one(&store.pool)
        .await
        .unwrap()
}

fn low_limits(max_pending_per_target: u32, max_automatic_hops: u32) -> WorkerDeliveryLimits {
    WorkerDeliveryLimits {
        max_pending_per_target: NonZeroU32::new(max_pending_per_target).unwrap(),
        max_automatic_hops: NonZeroU32::new(max_automatic_hops).unwrap(),
    }
}

#[path = "delivery_tests/owner_writer_tests.rs"]
mod owner_writer_tests;

#[path = "delivery_tests/approval_tests.rs"]
mod approval_tests;

#[path = "delivery_tests/lifetime_tests.rs"]
mod lifetime_tests;
#[path = "delivery_tests/upgrade_tests.rs"]
mod upgrade_tests;
