use serde_json::json;
use talos_types::{
    AgentTurnRef, SessionDeliveryAuthor, SessionDeliveryInput, SessionDeliveryTriggerSource,
};

use crate::{
    AgentRunMetrics, AgentRunOutput, AgentRunResult, AgentStopReason, AgentTurnCompleted,
    SessionHistoryTurn,
};

fn sample_turn() -> SessionHistoryTurn {
    SessionHistoryTurn {
        automation_input: None,
        delivery_input: None,
        identity: AgentTurnRef::new("session-1", "turn-1"),
        result: AgentRunResult::Completed(AgentRunOutput {
            messages: Vec::new(),
            completion: AgentTurnCompleted {
                stop_reason: AgentStopReason::EndTurn,
            },
            metrics: AgentRunMetrics::default(),
        }),
        preceding_notices: Vec::new(),
        notices: Vec::new(),
        completed_event_seq: 10,
        completed_at: 1_700_000_000,
    }
}

#[test]
fn session_history_turn_omits_absent_delivery_input_for_legacy_compatibility() {
    let turn = sample_turn();
    let encoded = serde_json::to_value(&turn).unwrap();
    assert!(
        encoded.as_object().unwrap().get("deliveryInput").is_none(),
        "ordinary turns must omit deliveryInput"
    );
    let decoded: SessionHistoryTurn = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, turn);
}

#[test]
fn session_history_turn_round_trips_delivery_input_attribution() {
    let mut turn = sample_turn();
    turn.delivery_input = Some(SessionDeliveryInput {
        delivery_id: "del-1".into(),
        trigger_source: Some(SessionDeliveryTriggerSource::User {
            user_id: "alice".into(),
        }),
        message_id: Some("msg-1".into()),
        author: Some(SessionDeliveryAuthor::User {
            user_id: "alice".into(),
        }),
        source_turn: None,
    });
    let encoded = serde_json::to_value(&turn).unwrap();
    assert_eq!(
        encoded["deliveryInput"],
        json!({
            "deliveryId": "del-1",
            "triggerSource": { "type": "user", "userId": "alice" },
            "messageId": "msg-1",
            "author": { "type": "user", "userId": "alice" }
        })
    );
    let decoded: SessionHistoryTurn = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, turn);
}
