use crate::test_support::{last_projected_event, ProjectTestEvents, TestExecutionEvents};
use std::sync::Arc;

use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentEvent, AgentEventPayload, AgentMessage,
    AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockDelta,
    AgentMessageBlockDeltaContent, AgentMessageBlockStarted, AgentMessageBlockStatus,
    AgentMessageRole, AgentMessageStarted, AgentMessageStatus, AgentTurnRef, TimelineEventPayload,
};
use talos_store::session::SqliteSessionStore;

use super::*;
use crate::test_support::{
    admit_empty_user_turn, commit_test_running_turn, complete_test_turn, timeline_fixture,
};
use crate::{TimelineSubscribeCommand, TimelineSubscriptionMessage, TimelineSubscriptionService};

struct Fixture {
    store: Arc<SqliteSessionStore>,
    service: TimelineEventService,
    active: talos_agent_api::TimelineActiveTurn,
    sequence: u64,
}

impl Fixture {
    async fn new() -> Self {
        let (store, service) = timeline_fixture().await;
        let identity = AgentTurnRef::new("session-1", "turn-1");
        let admitted = admit_empty_user_turn(&store, &identity, "input").await;
        Self {
            service,
            store,
            sequence: admitted.events.last().unwrap().event.sequence,
            active: admitted.active_turn.unwrap(),
        }
    }

    async fn finish(&self) -> talos_store::session::AgentEventRecord {
        last_projected_event(
            complete_test_turn(&self.store, &self.active.identity, self.sequence + 1, 12).await,
        )
    }

    async fn append(&mut self, payload: AgentEventPayload) {
        self.sequence += 1;
        let committed = self
            .store
            .project_test_events(TestExecutionEvents::new(vec![AgentEvent {
                identity: self.active.identity.clone(),
                sequence: self.sequence,
                occurred_at: 11,
                payload,
            }]))
            .await
            .unwrap();
        self.active = committed.active_turn.unwrap();
    }

    async fn start_text(&mut self) {
        self.append(AgentEventPayload::MessageStarted(AgentMessageStarted {
            message: AgentMessage {
                message_id: "answer".into(),
                turn_id: "turn-1".into(),
                role: AgentMessageRole::Agent,
                status: AgentMessageStatus::InProgress,
                blocks: vec![],
                created_at: 11,
                completed_at: None,
            },
        }))
        .await;
        self.append(AgentEventPayload::MessageBlockStarted(
            AgentMessageBlockStarted {
                message_id: "answer".into(),
                block: AgentMessageBlock {
                    block_id: "text".into(),
                    status: AgentMessageBlockStatus::Running,
                    content: AgentMessageBlockContent::AssistantText(AgentAssistantText {
                        phase: AgentAssistantTextPhase::FinalAnswer,
                        text: String::new(),
                    }),
                    started_at: 11,
                    completed_at: None,
                },
            },
        ))
        .await;
    }

    async fn text(&mut self, text: &str) {
        self.append(AgentEventPayload::MessageBlockDelta(
            AgentMessageBlockDelta {
                message_id: "answer".into(),
                block_id: "text".into(),
                delta: AgentMessageBlockDeltaContent::Text(text.into()),
            },
        ))
        .await;
    }
}

#[tokio::test]
async fn running_snapshot_covers_unadmitted_placement_notices_before_its_cursor() {
    use talos_agent_api::{
        AgentSystemNotice, GitPlacementAction, GitPlacementNotice, GitPlacementStatus,
        SystemNoticeContent, TimelineSystemNotice,
    };
    let mut f = Fixture::new().await;
    let notice = crate::test_support::publish_test_notice(
        &f.store,
        &f.service,
        TimelineSystemNotice {
            identity: AgentTurnRef::new("session-1", "unadmitted"),
            occurred_at: 11,
            notice: AgentSystemNotice {
                level: talos_types::TalosTimelineNoticeLevel::Error,
                content: SystemNoticeContent::GitPlacement(GitPlacementNotice {
                    operation_id: "placement-failure".into(),
                    action: GitPlacementAction::Branch,
                    status: GitPlacementStatus::Failed {
                        error: talos_error::ApiError::new(talos_error::ErrorCode::Conflict),
                    },
                }),
            },
        },
        Some("placement-finished".into()),
    )
    .await;
    f.start_text().await;

    let active = f
        .service
        .read_active_turn("session-1")
        .await
        .unwrap()
        .active_turn
        .unwrap();
    assert!(notice.event_seq < active.last_event_seq);
    assert_eq!(active.notices, vec![notice]);
}

#[tokio::test]
async fn steering_snapshot_at_a_withdrawal_preserves_the_execution_sequence() {
    let f = Fixture::new().await;
    let store = f.service.journal().await.unwrap();
    let identity = f.active.identity.clone();
    let scope = store
        .session_scope(&identity.session_id)
        .await
        .unwrap()
        .unwrap();
    let sequence = f.sequence + 1;
    let input = agent_protocol::completed_agent_user_input(
        &identity.turn_id,
        "steer",
        talos_agent_api::AgentUserInput {
            content: vec![talos_agent_api::AgentUserContent::Text {
                text: "later".into(),
            }],
        },
        11,
    )
    .unwrap();
    let command = agent_protocol::AgentExecutionCommand::Input {
        params: Box::new(agent_protocol::AgentInputParams {
            session_input: None,
            agent_origin: None,
            command: None,
            provider_kind: scope.provider_kind,
            bound_agent_id: scope.bound_agent_id.clone(),
            identity: identity.clone(),
            input: input.clone(),
        }),
    };
    let mut checkpoint = f
        .service
        .turn_checkpoint(
            &identity,
            TimelineEventId::from(f.active.last_event_id.clone())
                .event_seq()
                .unwrap(),
        )
        .await
        .unwrap();
    checkpoint.last_sequence = sequence;
    store
        .admit(
            &scope,
            &command,
            vec![AgentEvent {
                identity: identity.clone(),
                sequence,
                occurred_at: 11,
                payload: AgentEventPayload::SteeringSubmitted(input.clone()),
            }],
            &checkpoint,
        )
        .await
        .unwrap();
    let before = f
        .service
        .read_active_turn(&identity.session_id)
        .await
        .unwrap()
        .active_turn
        .unwrap();
    assert_eq!(before.pending_steering, Some(vec![input]));
    let (receipt, _) = store
        .withdraw_turn_input(
            &scope,
            talos_agent_api::WithdrawTurnInputRequest {
                identity: identity.clone(),
                message_id: "steer".into(),
                client_request_id: "withdraw".into(),
            },
        )
        .await
        .unwrap();
    let after = f
        .service
        .read_active_turn(&identity.session_id)
        .await
        .unwrap()
        .active_turn
        .unwrap();
    assert_eq!(after.last_event_seq, receipt.revision);
    assert_eq!(after.last_sequence, before.last_sequence);
    assert_eq!(after.messages, before.messages);
    assert_eq!(after.pending_steering, Some(vec![]));
    assert_eq!(after.notices, before.notices);
}

#[tokio::test]
async fn running_turn_query_returns_content_and_resumes_only_after_its_offset() {
    let mut f = Fixture::new().await;
    f.start_text().await;
    // Cross the canonical scan page boundary; response size follows content,
    // not the count of individual token events.
    for _ in 0..2050 {
        f.text("x").await;
    }
    let response = f.service.read_active_turn("session-1").await.unwrap();
    let snapshot = response.active_turn.clone().unwrap();
    assert_eq!(response.history_generation, Some(0));
    assert_eq!(response.last_completed_event_seq, 0);
    assert_eq!(
        snapshot.last_event_seq,
        TimelineEventId::from(f.active.last_event_id.clone())
            .event_seq()
            .unwrap()
    );
    assert_eq!(snapshot.last_sequence, f.sequence);
    assert_eq!(snapshot.messages.len(), 2);
    assert_eq!(
        snapshot.messages[1].blocks[0].content,
        AgentMessageBlockContent::AssistantText(AgentAssistantText {
            phase: AgentAssistantTextPhase::FinalAnswer,
            text: "x".repeat(2050),
        })
    );
    let wire = serde_json::to_value(&response).unwrap();
    assert_eq!(
        wire["activeTurn"]["lastEventId"],
        snapshot.active_turn.last_event_id
    );
    assert_eq!(
        serde_json::from_value::<SessionActiveTurnResponse>(wire).unwrap(),
        response
    );

    f.text("tail").await;
    let subscriptions = TimelineSubscriptionService::new(Arc::new(f.service));
    let mut subscription = subscriptions
        .subscribe(TimelineSubscribeCommand {
            session_id: "session-1".into(),
            turn_id: None,
            after_event_id: Some(TimelineEventId::from(snapshot.active_turn.last_event_id)),
            replay_limit: 1,
            close_when_idle: false,
            close_on_terminal: false,
        })
        .await
        .unwrap();
    assert_eq!(subscription.replay.events.len(), 1);
    assert_eq!(subscription.replay.next_cursor, None);
    let TimelineSubscriptionMessage::Event(event) = subscription.events.recv().await.unwrap()
    else {
        panic!("expected the next delta");
    };
    let TimelineEventPayload::Agent(event) = event.event else {
        panic!("expected Agent event");
    };
    assert_eq!(event.sequence, snapshot.last_sequence + 1);
    assert_eq!(
        event.payload,
        AgentEventPayload::MessageBlockDelta(AgentMessageBlockDelta {
            message_id: "answer".into(),
            block_id: "text".into(),
            delta: AgentMessageBlockDeltaContent::Text("tail".into()),
        })
    );
}

#[tokio::test]
async fn running_turn_read_never_claims_content_after_the_captured_offset() {
    let mut f = Fixture::new().await;
    f.start_text().await;
    f.text("before").await;
    let captured = f
        .service
        .display_active_turn("session-1")
        .await
        .unwrap()
        .unwrap();
    let sequence = f.sequence;
    f.text("after").await;
    let snapshot = f
        .service
        .read_turn_snapshot(captured.clone(), 0)
        .await
        .unwrap();
    assert_eq!(snapshot.active_turn, captured);
    assert_eq!(snapshot.last_sequence, sequence);
    assert_eq!(
        snapshot.messages[1].blocks[0].content,
        AgentMessageBlockContent::AssistantText(AgentAssistantText {
            phase: AgentAssistantTextPhase::FinalAnswer,
            text: "before".into(),
        })
    );
}

#[tokio::test]
async fn completion_after_running_turn_capture_is_delivered_after_its_offset() {
    let f = Fixture::new().await;
    let captured = f
        .service
        .display_active_turn("session-1")
        .await
        .unwrap()
        .unwrap();
    let terminal = f.finish().await;
    let snapshot = f.service.read_turn_snapshot(captured, 0).await.unwrap();
    assert_eq!(snapshot.last_sequence, f.sequence);
    let idle = f.service.read_active_turn("session-1").await.unwrap();
    assert_eq!(idle.active_turn, None);
    assert_eq!(idle.last_completed_event_seq, terminal.event_seq);
    let replay = f
        .service
        .list_events_after(
            "session-1",
            Some(&TimelineEventId::from(snapshot.active_turn.last_event_id)),
            10,
        )
        .await
        .unwrap();
    assert_eq!(
        replay
            .iter()
            .map(|event| event.event_seq)
            .collect::<Vec<_>>(),
        vec![terminal.event_seq]
    );
}

#[tokio::test]
async fn parallel_history_boundary_covers_the_preceding_completed_turn() {
    let f = Fixture::new().await;
    let terminal = f.finish().await;
    let next = commit_test_running_turn(
        f.store.as_ref(),
        AgentTurnRef::new("session-1", "turn-2"),
        AgentMessage {
            message_id: "next-input".into(),
            turn_id: "turn-2".into(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: vec![],
            created_at: 13,
            completed_at: Some(13),
        },
    )
    .await;
    let response = f.service.read_active_turn("session-1").await.unwrap();
    assert_eq!(response.last_completed_event_seq, terminal.event_seq);
    let snapshot = response.active_turn.unwrap();
    assert_eq!(
        snapshot.last_event_seq,
        next.events.last().unwrap().event_seq
    );
    assert_eq!(snapshot.active_turn.identity.turn_id, "turn-2");
}
