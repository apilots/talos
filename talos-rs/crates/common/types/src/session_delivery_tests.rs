use serde_json::json;

use crate::{
    AgentRef, AgentTurnRef, SessionDeliveryAuthor, SessionDeliveryInput, SessionDeliveryStatus,
    SessionDeliveryTriggerSource, SessionSendInput, SessionSendRequest, SessionSendResponse,
};

#[test]
fn session_send_request_wire_contract_is_strict_and_camel_case() {
    let text_req = SessionSendRequest {
        client_request_id: "req-1".into(),
        session_id: "session-target".into(),
        input: SessionSendInput::Text {
            text: "hello target".into(),
        },
    };
    let encoded = serde_json::to_value(&text_req).unwrap();
    assert_eq!(
        encoded,
        json!({
            "clientRequestId": "req-1",
            "sessionId": "session-target",
            "input": {
                "type": "text",
                "text": "hello target"
            }
        })
    );
    assert_eq!(
        serde_json::from_value::<SessionSendRequest>(encoded).unwrap(),
        text_req
    );

    let forward_req = SessionSendRequest {
        client_request_id: "req-2".into(),
        session_id: "session-target".into(),
        input: SessionSendInput::Forward {
            turn: AgentTurnRef::new("session-source", "turn-source"),
            message_id: "msg-orig".into(),
        },
    };
    let encoded_forward = serde_json::to_value(&forward_req).unwrap();
    assert_eq!(
        encoded_forward,
        json!({
            "clientRequestId": "req-2",
            "sessionId": "session-target",
            "input": {
                "type": "forward",
                "turn": {
                    "sessionId": "session-source",
                    "turnId": "turn-source"
                },
                "messageId": "msg-orig"
            }
        })
    );
    assert_eq!(
        serde_json::from_value::<SessionSendRequest>(encoded_forward).unwrap(),
        forward_req
    );

    // Unknown fields at top level or inside tagged input are rejected.
    assert!(serde_json::from_value::<SessionSendRequest>(json!({
        "clientRequestId": "req-1",
        "sessionId": "session-target",
        "userId": "forged",
        "input": { "type": "text", "text": "hello" }
    }))
    .is_err());
    assert!(serde_json::from_value::<SessionSendRequest>(json!({
        "clientRequestId": "req-1",
        "sessionId": "session-target",
        "input": { "type": "text", "text": "hello", "sourceSessionId": "s1" }
    }))
    .is_err());
    assert!(serde_json::from_value::<SessionSendRequest>(json!({
        "clientRequestId": "req-1",
        "sessionId": "session-target",
        "input": {
            "type": "forward",
            "turn": { "sessionId": "s1", "turnId": "t1" },
            "messageId": "m1",
            "extra": true
        }
    }))
    .is_err());
}

#[test]
fn session_send_response_statuses_round_trip() {
    let cases = [
        (
            SessionSendResponse {
                delivery_id: "del-1".into(),
                message_id: "msg-1".into(),
                status: SessionDeliveryStatus::Pending,
            },
            json!({
                "deliveryId": "del-1",
                "messageId": "msg-1",
                "status": { "type": "pending" }
            }),
        ),
        (
            SessionSendResponse {
                delivery_id: "del-2".into(),
                message_id: "msg-2".into(),
                status: SessionDeliveryStatus::Admitted {
                    turn: AgentTurnRef::new("session-target", "turn-9"),
                },
            },
            json!({
                "deliveryId": "del-2",
                "messageId": "msg-2",
                "status": {
                    "type": "admitted",
                    "turn": { "sessionId": "session-target", "turnId": "turn-9" }
                }
            }),
        ),
        (
            SessionSendResponse {
                delivery_id: "del-3".into(),
                message_id: "msg-3".into(),
                status: SessionDeliveryStatus::Rejected {
                    reason: "Target Session history changed.".into(),
                },
            },
            json!({
                "deliveryId": "del-3",
                "messageId": "msg-3",
                "status": {
                    "type": "rejected",
                    "reason": "Target Session history changed."
                }
            }),
        ),
    ];
    for (value, expected) in cases {
        assert_eq!(serde_json::to_value(&value).unwrap(), expected);
        assert_eq!(
            serde_json::from_value::<SessionSendResponse>(expected).unwrap(),
            value
        );
    }
}

#[test]
fn session_delivery_input_omits_absent_and_redacted_fields() {
    let redacted = SessionDeliveryInput {
        delivery_id: "del-redacted".into(),
        trigger_source: None,
        message_id: None,
        author: None,
        source_turn: None,
    };
    assert_eq!(
        serde_json::to_value(&redacted).unwrap(),
        json!({ "deliveryId": "del-redacted" })
    );
    assert_eq!(
        serde_json::from_value::<SessionDeliveryInput>(json!({ "deliveryId": "del-redacted" }))
            .unwrap(),
        redacted
    );

    let full = SessionDeliveryInput {
        delivery_id: "del-fwd".into(),
        trigger_source: Some(SessionDeliveryTriggerSource::Agent {
            agent: AgentRef {
                node_id: "embedded".into(),
                agent_id: "reviewer".into(),
            },
        }),
        message_id: Some("msg-orig".into()),
        author: Some(SessionDeliveryAuthor::User {
            user_id: "alice".into(),
        }),
        source_turn: Some(AgentTurnRef::new("session-src", "turn-src")),
    };
    let encoded = serde_json::to_value(&full).unwrap();
    assert_eq!(
        encoded,
        json!({
            "deliveryId": "del-fwd",
            "triggerSource": {
                "type": "agent",
                "agent": { "nodeId": "embedded", "agentId": "reviewer" }
            },
            "messageId": "msg-orig",
            "author": { "type": "user", "userId": "alice" },
            "sourceTurn": { "sessionId": "session-src", "turnId": "turn-src" }
        })
    );
    assert_eq!(
        serde_json::from_value::<SessionDeliveryInput>(encoded).unwrap(),
        full
    );
}

#[test]
fn history_delivery_attribution_requires_explicit_opt_in() {
    let mut request: crate::SessionHistoryRequest = serde_json::from_value(json!({
        "sessionId": "target", "cursor": null, "limit": null,
    }))
    .unwrap();
    assert!(!request.include_delivery_input);
    assert!(serde_json::to_value(&request)
        .unwrap()
        .get("includeDeliveryInput")
        .is_none());
    request.include_delivery_input = true;
    assert_eq!(
        serde_json::to_value(request).unwrap()["includeDeliveryInput"],
        true
    );
}
