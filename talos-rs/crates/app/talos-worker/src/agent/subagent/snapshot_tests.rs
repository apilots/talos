use super::*;
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentMessage, AgentMessageBlock,
    AgentMessageBlockContent, AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus,
    AgentRunMetrics, AgentStopReason, AgentTurnCompleted,
};
use talos_error::ErrorCode;

async fn fixture() -> (tempfile::TempDir, SubagentService, AgentSessionContext) {
    let home = tempfile::tempdir().unwrap();
    let store = Arc::new(
        WorkerExecutionStore::open(&home.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let session = admit(&store, "root", SessionTreeIdentity::Primary).await;
    let review = admit(&store, "review", child("root", "/root/review")).await;
    (
        home,
        SubagentService {
            store,
            session,
            execution: None,
        },
        review,
    )
}
fn request() -> WaitSubagentRequest {
    WaitSubagentRequest {
        caller: caller("root"),
        target: AgentTarget::DirectChild {
            name: "review".into(),
        },
        timeout_ms: 0,
    }
}
fn completed() -> AgentEventPayload {
    AgentEventPayload::TurnCompleted(AgentTurnCompleted {
        stop_reason: AgentStopReason::EndTurn,
    })
}
async fn append(
    service: &SubagentService,
    session: &AgentSessionContext,
    mut payloads: Vec<AgentEventPayload>,
    text: Option<AgentAssistantText>,
) {
    let mut state = checkpoint(1);
    if let Some(content) = text {
        let message = AgentMessage {
            message_id: "update".into(),
            turn_id: "turn-1".into(),
            role: AgentMessageRole::Agent,
            status: AgentMessageStatus::Completed,
            blocks: vec![AgentMessageBlock {
                block_id: "update-block".into(),
                status: AgentMessageBlockStatus::Completed,
                content: AgentMessageBlockContent::AssistantText(content),
                started_at: 2,
                completed_at: Some(2),
            }],
            created_at: 2,
            completed_at: Some(2),
        };
        let mut opening = message.clone();
        opening.status = AgentMessageStatus::InProgress;
        opening.blocks.clear();
        opening.completed_at = None;
        let block = message.blocks[0].clone();
        let mut running = block.clone();
        running.status = AgentMessageBlockStatus::Running;
        running.completed_at = None;
        payloads.splice(
            ..0,
            [
                AgentEventPayload::MessageStarted(talos_agent_api::AgentMessageStarted {
                    message: opening,
                }),
                AgentEventPayload::MessageBlockStarted(talos_agent_api::AgentMessageBlockStarted {
                    message_id: message.message_id.clone(),
                    block: running,
                }),
                AgentEventPayload::MessageBlockCompleted(
                    talos_agent_api::AgentMessageBlockCompleted {
                        message_id: message.message_id.clone(),
                        block,
                    },
                ),
                AgentEventPayload::MessageCompleted(message.clone()),
            ],
        );
        state.messages.push(message);
    }
    let settlement =
        payloads
            .last()
            .unwrap()
            .is_terminal()
            .then(|| AgentExecutionSettlement::Finished {
                memory_usage: vec![],
                metrics: Default::default(),
            });
    let events = payloads
        .into_iter()
        .map(|payload| {
            state.last_sequence += 1;
            event(&session.session_id, state.last_sequence, payload)
        })
        .collect();
    service
        .store
        .append(session, events, &state, settlement)
        .await
        .unwrap();
}

#[tokio::test]
async fn list_returns_the_complete_deterministic_agent_tree() {
    let (_home, service, _) = fixture().await;
    admit(
        &service.store,
        "analysis",
        child("review", "/root/review/analysis"),
    )
    .await;
    admit(&service.store, "design", child("root", "/root/design")).await;
    let tree = service
        .list(ListSubagentsRequest {
            caller: caller("root"),
        })
        .await
        .unwrap();
    assert_eq!(tree.children.len(), 2);
    assert_eq!(tree.children[0].snapshot.subagent.session_id, "design");
    assert_eq!(tree.children[1].snapshot.subagent.session_id, "review");
    assert_eq!(tree.children[1].children.len(), 1);
    assert_eq!(
        tree.children[1].children[0].snapshot.subagent.session_id,
        "analysis"
    );
}
#[tokio::test]
async fn list_rejects_an_agent_tree_beyond_the_response_limit() {
    let (_home, service, _) = fixture().await;
    for i in 0..20 {
        let id = format!("child_{i}");
        let session = admit(&service.store, &id, child("root", &format!("/root/{id}"))).await;
        append(
            &service,
            &session,
            vec![],
            Some(AgentAssistantText {
                phase: AgentAssistantTextPhase::Commentary,
                text: "x".repeat(2048),
            }),
        )
        .await;
    }
    assert!(service
        .list(ListSubagentsRequest {
            caller: caller("root")
        })
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
}
#[tokio::test]
async fn wait_pending_snapshot_exposes_bounded_latest_commentary() {
    let (_home, service, session) = fixture().await;
    append(
        &service,
        &session,
        vec![],
        Some(AgentAssistantText {
            phase: AgentAssistantTextPhase::Commentary,
            text: "reviewing ".repeat(400),
        }),
    )
    .await;
    let mut query = request();
    query.timeout_ms = 1;
    let result = service.wait(query).await.unwrap();
    assert_eq!(result.subagent.session_id, "review");
    assert_eq!(result.agent_id, "agent");
    assert!(matches!(result.outcome, SubagentOutcome::Running { .. }));
    let update = result.latest_update.unwrap();
    assert_eq!(update.kind, talos_types::SubagentUpdateKind::Commentary);
    assert!(update.text.starts_with("reviewing "));
    assert_eq!(update.text.len(), 2048);
    assert!(update.truncated);
}
#[tokio::test]
async fn wait_reduces_a_completed_child_beyond_the_legacy_event_page() {
    let (_home, service, session) = fixture().await;
    let mut payloads = vec![AgentEventPayload::MetricsUpdated(AgentRunMetrics::default()); 260];
    payloads.push(completed());
    append(
        &service,
        &session,
        payloads,
        Some(AgentAssistantText {
            phase: AgentAssistantTextPhase::FinalAnswer,
            text: "AGENT_CHILD_OK".into(),
        }),
    )
    .await;
    let result = service.wait(request()).await.unwrap();
    assert!(
        matches!(&result.outcome,SubagentOutcome::Completed{output,truncated:false,..} if output=="AGENT_CHILD_OK")
    );
    let query = request();
    let again = service
        .interrupt(InterruptSubagentRequest {
            caller: query.caller.clone(),
            target: query.target.clone(),
        })
        .await
        .unwrap();
    assert_eq!(again, result);
    assert!(service
        .send_message(SendSubagentMessageRequest {
            caller: query.caller,
            target: query.target,
            message: "too late".into()
        })
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
}
#[tokio::test]
async fn failed_outcome_exposes_a_bounded_preview_with_truncation_marker() {
    let (_home, service, session) = fixture().await;
    append(
        &service,
        &session,
        vec![AgentEventPayload::TurnFailed(AgentTurnFailed {
            error: talos_error::ApiError {
                code: ErrorCode::InternalError,
                message: "failed ".repeat(400),
                localization: None,
            },
            retryable: false,
        })],
        None,
    )
    .await;
    let result = service.wait(request()).await.unwrap();
    assert!(
        matches!(&result.outcome,SubagentOutcome::Failed{error,truncated:true,..} if error.len()==2048)
    );
}
#[tokio::test]
async fn every_existing_child_operation_rejects_a_stale_caller_turn() {
    let (_home, service, _) = fixture().await;
    let mut other = request();
    let foreign = admit(&service.store, "other", SessionTreeIdentity::Primary).await;
    other.caller = caller("other");
    let foreign_service = SubagentService {
        store: service.store.clone(),
        session: foreign,
        execution: None,
    };
    assert!(foreign_service
        .wait(other)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    append(&service, &service.session, vec![completed()], None).await;
    let query = request();
    let caller = query.caller;
    let target = query.target;
    let invalid = ErrorCode::InvalidRequest;
    assert!(service.wait(request()).await.unwrap_err().is_code(invalid));
    assert!(service
        .interrupt(InterruptSubagentRequest {
            caller: caller.clone(),
            target: target.clone()
        })
        .await
        .unwrap_err()
        .is_code(invalid));
    assert!(AgentControl::follow_up(
        &service,
        FollowUpSubagentRequest {
            caller: caller.clone(),
            target: target.clone(),
            prompt: "continue".into()
        }
    )
    .await
    .unwrap_err()
    .is_code(invalid));
    assert!(service
        .send_message(SendSubagentMessageRequest {
            caller: caller.clone(),
            target,
            message: "continue".into()
        })
        .await
        .unwrap_err()
        .is_code(invalid));
    assert!(service
        .list(ListSubagentsRequest { caller })
        .await
        .unwrap_err()
        .is_code(invalid));
}
