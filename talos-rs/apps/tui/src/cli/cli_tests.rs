use super::*;
use std::collections::{HashMap, HashSet};
use talos_sdk::{
    AgentAssistantText, AgentAssistantTextPhase, AgentEvent, AgentEventPayload, AgentMessageBlock,
    AgentMessageBlockCompleted, AgentMessageBlockContent, AgentMessageBlockStatus, AgentRunMetrics,
    AgentStopReason, AgentTurnCompleted, AgentTurnFailed, AgentTurnRef, ErrorCode, TimelineEvent,
    TokenUsage,
};

#[test]
fn exec_prints_a_waiting_contract() {
    let pending = AgentPendingInput::Message {
        action_id: "action-1".into(),
        prompt: "Need a choice".into(),
    };
    let line = waiting_input_line("session-1", "turn-1", &pending);
    assert!(line.starts_with(
        "WAITING_FOR_INPUT session=session-1 turn=turn-1 kind=message action_id=action-1 request="
    ));
    let request = line.split_once("request=").unwrap().1;
    let parsed: serde_json::Value = serde_json::from_str(request).unwrap();
    assert_eq!(parsed["type"], "message");
    assert_eq!(parsed["actionId"], "action-1");
    assert_eq!(parsed["prompt"], "Need a choice");

    let status: serde_json::Value =
        serde_json::from_str(&exec_result_line("session-1", "turn-1", "waiting")).unwrap();
    assert_eq!(
        status,
        serde_json::json!({
            "sessionId": "session-1",
            "turnId": "turn-1",
            "status": "waiting",
        })
    );
}

#[tokio::test]
async fn waiting_finishes_with_the_latest_usage_while_the_stream_is_still_open() {
    let (sender, receiver) = mpsc::channel(3);
    let first = TokenUsage {
        input_tokens: 10,
        total_tokens: 10,
        ..Default::default()
    };
    let last = TokenUsage {
        input_tokens: 20,
        output_tokens: 5,
        total_tokens: 25,
        cache_read_input_tokens: Some(3),
        ..Default::default()
    };
    for usage in [first, last.clone()] {
        sender
            .send(timeline_event(AgentEventPayload::MetricsUpdated(
                AgentRunMetrics {
                    usage,
                    ..Default::default()
                },
            )))
            .await
            .unwrap();
    }
    sender
        .send(timeline_event(AgentEventPayload::WaitingForInput(
            AgentPendingInput::Message {
                action_id: "action-1".into(),
                prompt: "Waiting".into(),
            },
        )))
        .await
        .unwrap();
    let mut observation = ExecObservation::default();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        render_timeline_events(
            talos_sdk::TimelineEventStream::new(receiver),
            &mut observation,
        ),
    )
    .await
    .expect("waiting should stop before the sender is dropped");
    assert!(result.unwrap_err().is::<ExecWaitingForInput>());
    assert_eq!(observation.metrics.unwrap().usage, last);
}

#[tokio::test]
async fn exec_reports_a_stream_that_closes_without_a_terminal_event() {
    let (sender, receiver) = mpsc::channel(1);
    drop(sender);
    let mut observation = ExecObservation::default();
    assert!(render_timeline_events(
        talos_sdk::TimelineEventStream::new(receiver),
        &mut observation
    )
    .await
    .is_err());
    assert_eq!(observation.metrics, None);
}

#[test]
fn parses_tui_default_command() {
    assert!(matches!(
        talos_cli::parse(["talos"]),
        Ok(talos_cli::Mode::Tui)
    ));
}

#[test]
fn render_event_keeps_exec_open_after_the_final_answer_block_completes() {
    let mut phases = HashMap::from([("final-1".to_string(), AgentAssistantTextPhase::FinalAnswer)]);
    let mut texts = HashMap::new();
    let mut written = HashSet::new();
    let mut output = String::new();
    let mut stdout = std::io::stdout();
    let event = timeline_event(AgentEventPayload::MessageBlockCompleted(
        AgentMessageBlockCompleted {
            message_id: "message-1".to_string(),
            block: AgentMessageBlock {
                block_id: "final-1".to_string(),
                status: AgentMessageBlockStatus::Completed,
                content: AgentMessageBlockContent::AssistantText(AgentAssistantText {
                    phase: AgentAssistantTextPhase::FinalAnswer,
                    text: "done".to_string(),
                }),
                started_at: 1,
                completed_at: Some(1),
            },
        },
    ));

    let should_finish = render_event(
        &event,
        &mut phases,
        &mut texts,
        &mut written,
        &mut output,
        &mut stdout,
    )
    .expect("final answer should render");

    assert!(!should_finish);
    assert_eq!(output, "done");
}

#[test]
fn render_event_finishes_exec_on_turn_completed() {
    let should_finish = render(AgentEventPayload::TurnCompleted(AgentTurnCompleted {
        stop_reason: AgentStopReason::EndTurn,
    }))
    .expect("turn completion should finish");

    assert!(should_finish);
}

#[test]
fn render_event_returns_the_canonical_turn_failure() {
    let error = render(AgentEventPayload::TurnFailed(AgentTurnFailed {
        error: talos_error::ApiError {
            code: ErrorCode::ProviderUnavailable,
            message: "provider request failed".to_string(),
            localization: None,
        },
        retryable: true,
    }))
    .expect_err("turn failure should fail exec mode");

    assert_eq!(error.to_string(), "provider request failed");
}

fn render(payload: AgentEventPayload) -> Result<bool, Box<dyn std::error::Error>> {
    render_event(
        &timeline_event(payload),
        &mut HashMap::new(),
        &mut HashMap::new(),
        &mut HashSet::new(),
        &mut String::new(),
        &mut std::io::stdout(),
    )
}

fn timeline_event(payload: AgentEventPayload) -> TimelineEvent {
    TimelineEvent {
        event_id: "event-1".to_string(),
        event_seq: 1,
        persisted_at: 1,
        event: talos_sdk::TimelineEventPayload::Agent(AgentEvent {
            identity: AgentTurnRef::new("session-1", "turn-1"),
            sequence: 1,
            occurred_at: 1,
            payload,
        }),
    }
}

#[test]
fn exec_event_journal_is_readable_before_terminal_export() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut observation = ExecObservation::default();
    observation.journal = Some(file.reopen().unwrap());
    let envelope = timeline_event(AgentEventPayload::MetricsUpdated(AgentRunMetrics {
        usage: TokenUsage {
            input_tokens: 17,
            ..Default::default()
        },
        ..Default::default()
    }));
    let talos_sdk::TimelineEventPayload::Agent(event) = envelope.event else {
        panic!("agent event expected");
    };
    observation.record(&event).unwrap();
    let snapshot = AgentEvent {
        identity: event.identity.clone(),
        sequence: 2,
        occurred_at: 2,
        payload: AgentEventPayload::MessageSnapshot(talos_sdk::AgentMessage {
            message_id: "native-message".into(),
            turn_id: "turn-1".into(),
            role: talos_sdk::AgentMessageRole::Agent,
            status: talos_sdk::AgentMessageStatus::InProgress,
            blocks: vec![],
            created_at: 1,
            completed_at: None,
        }),
    };
    observation.record(&snapshot).unwrap();
    let written = std::fs::read_to_string(file.path()).unwrap();
    assert!(written.ends_with('\n'));
    let saved: Vec<AgentEvent> = written
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(saved, vec![event, snapshot]);
}

#[tokio::test]
async fn exec_preserves_the_typed_cleanup_error_when_observation_ends() {
    let (sender, receiver) = mpsc::channel(2);
    let mut event = timeline_event(AgentEventPayload::MetricsUpdated(AgentRunMetrics::default()));
    sender.send(event.clone()).await.unwrap();
    event.event = talos_sdk::TimelineEventPayload::SystemNotice(talos_sdk::TimelineSystemNotice {
        identity: AgentTurnRef::new("session-1", "turn-1"),
        occurred_at: 2,
        notice: talos_sdk::AgentSystemNotice {
            level: talos_types::TalosTimelineNoticeLevel::Warning,
            content: talos_sdk::SystemNoticeContent::Error(
                talos_error::TalosError::new(
                    ErrorCode::RunCleanupUnconfirmed,
                    "Execution cleanup remains unconfirmed.",
                )
                .to_api_error(),
            ),
        },
    });
    sender.send(event).await.unwrap();
    let (close_tx, close_rx) = tokio::sync::oneshot::channel();
    close_tx
        .send(
            talos_error::TalosError::new(
                ErrorCode::RunCleanupUnconfirmed,
                "Execution cleanup remains unconfirmed.",
            )
            .to_api_error(),
        )
        .unwrap();
    drop(sender);

    let mut observation = ExecObservation::default();
    let error = render_timeline_events(
        talos_sdk::TimelineEventStream::with_close_error(receiver, close_rx),
        &mut observation,
    )
    .await
    .unwrap_err();
    assert!(error
        .downcast_ref::<talos_error::TalosError>()
        .is_some_and(|error| error.is_code(ErrorCode::RunCleanupUnconfirmed)));
    assert!(observation.metrics.is_some());
}
