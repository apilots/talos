//! Typed bounded projection of committed Worker execution events.
pub use crate::generated_pb_codecs::{
    decode_event_cursor as decode_cursor, encode_event_cursor_infallible as encode_cursor,
};

use crate::{
    AgentCommittedEvent, AgentSessionEventCursor, AgentSessionEventsResult,
    MAX_EXECUTION_PAGE_BYTES, MAX_EXECUTION_PAGE_EVENTS,
};
use agent_pb as pb;
use prost::Message;
use talos_error::{ErrorCode, TalosError, TalosResult};

pub(crate) fn validate_cursor(value: &AgentSessionEventCursor) -> TalosResult<()> {
    if value.session_id.is_empty() || value.offset < 0 {
        return Err(invalid());
    }
    Ok(())
}
pub fn encode_page(value: AgentSessionEventsResult) -> TalosResult<pb::AgentSessionEventsPage> {
    let page = crate::generated_pb_codecs::encode_agent_session_events_page(value)?;
    validate_size(&page)?;
    Ok(page)
}

pub fn decode_page(value: pb::AgentSessionEventsPage) -> TalosResult<AgentSessionEventsResult> {
    validate_size(&value)?;
    crate::generated_pb_codecs::decode_agent_session_events_page(value)
}

pub(crate) fn validate_record(record: &AgentCommittedEvent) -> TalosResult<()> {
    if record.cursor.session_id != record.event.identity.session_id
        || record.history_supplement.as_ref().is_some_and(|capture| {
            capture.identity != record.event.identity || !record.event.payload.is_terminal()
        })
        || (record.automation_input.is_some() && record.delivery_input.is_some())
        || record.delivery_input.as_ref().is_some_and(|delivery_id| {
            delivery_id.trim().is_empty()
                || record.event.sequence < 2
                || !matches!(
                    &record.event.payload,
                    talos_agent_api::AgentEventPayload::MessageCompleted(message)
                        if message.role == talos_agent_api::AgentMessageRole::User
                            && message.message_id == *delivery_id
                )
        })
    {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn validate_page(page: &AgentSessionEventsResult) -> TalosResult<()> {
    let next = &page.next_cursor;
    if page.events.iter().any(|record| {
        record.cursor.session_id != next.session_id
            || record.cursor.generation != next.generation
            || record.cursor.offset > next.offset
    }) || page
        .events
        .windows(2)
        .any(|pair| pair[0].cursor.offset >= pair[1].cursor.offset)
    {
        return Err(invalid());
    }
    let mut turn_has_completed_message = std::collections::HashSet::new();
    let mut turn_has_delivery = std::collections::HashSet::new();
    for record in &page.events {
        let turn_id = &record.event.identity.turn_id;
        if matches!(
            record.event.payload,
            talos_agent_api::AgentEventPayload::TurnStarted(_)
        ) && (record.event.sequence != 1 || turn_has_delivery.contains(turn_id))
        {
            return Err(invalid());
        }
        if record.delivery_input.is_some()
            && (turn_has_completed_message.contains(turn_id) || !turn_has_delivery.insert(turn_id))
        {
            return Err(invalid());
        }
        if matches!(
            record.event.payload,
            talos_agent_api::AgentEventPayload::MessageCompleted(_)
        ) {
            turn_has_completed_message.insert(turn_id);
        }
    }
    Ok(())
}
fn validate_size(page: &pb::AgentSessionEventsPage) -> TalosResult<()> {
    if page.events.len() > MAX_EXECUTION_PAGE_EVENTS
        || page.encoded_len() > MAX_EXECUTION_PAGE_BYTES
    {
        return Err(invalid());
    }
    Ok(())
}
pub(crate) fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Worker execution replay payload is invalid or exceeds its bounded limit.",
    )
}

pub(crate) fn encode_model_ref(model: talos_types::ModelRef) -> pb::ModelSelection {
    pb::ModelSelection {
        provider: model.provider,
        model_id: model.id,
        reasoning_effort: None,
        agent_options: None,
    }
}

pub(crate) fn decode_model_ref(model: pb::ModelSelection) -> TalosResult<talos_types::ModelRef> {
    if model.provider.is_empty() || model.model_id.is_empty() {
        return Err(invalid());
    }
    Ok(talos_types::ModelRef {
        provider: model.provider,
        id: model.model_id,
    })
}

pub(crate) fn validate_memory_usage(usage: &crate::AgentMemoryModelUsage) -> TalosResult<()> {
    if usage.request_id.is_empty() || usage.timezone.is_empty() {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn encode_capture(
    value: &talos_agent_api::trajectory::SessionHistorySupplement,
) -> TalosResult<Vec<u8>> {
    if !value.payloads.is_empty() {
        return Err(invalid());
    }
    let bytes = serde_json::to_vec(value).map_err(|error| {
        TalosError::internal_with_source("Encode sealed execution capture.", error)
    })?;
    if bytes.len() > crate::MAX_EXECUTION_CAPTURE_BYTES {
        return Err(invalid());
    }
    Ok(bytes)
}
pub(crate) fn decode_capture(
    bytes: &[u8],
) -> TalosResult<Option<talos_agent_api::trajectory::SessionHistorySupplement>> {
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.len() > crate::MAX_EXECUTION_CAPTURE_BYTES {
        return Err(invalid());
    }
    let value: talos_agent_api::trajectory::SessionHistorySupplement =
        serde_json::from_slice(bytes).map_err(|error| {
            TalosError::from_source(
                ErrorCode::InvalidRequest,
                "Sealed execution capture is invalid.",
                error,
            )
        })?;
    if !value.payloads.is_empty() {
        return Err(invalid());
    }
    Ok(Some(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{harness_pb, AgentExecutionSettlement};
    #[test]
    fn bounded_replay_preserves_model_command_and_background_memory_usage() {
        let model = talos_types::ModelRef {
            provider: "test".into(),
            id: "model".into(),
        };
        let identity = talos_agent_api::AgentTurnRef::new("session", "turn");
        let first = AgentCommittedEvent {
            execution_purpose: crate::AgentExecutionPurpose::Turn,
            history_supplement: None,
            execution_model: Some(model.clone()),
            cursor: AgentSessionEventCursor {
                session_id: "session".into(),
                generation: 2,
                offset: 10,
            },
            event: talos_agent_api::AgentEvent {
                identity: identity.clone(),
                sequence: 5,
                occurred_at: 1,
                payload: talos_agent_api::AgentEventPayload::MessageCompleted(
                    talos_agent_api::AgentMessage {
                        message_id: "input".into(),
                        turn_id: "turn".into(),
                        role: talos_agent_api::AgentMessageRole::User,
                        status: talos_agent_api::AgentMessageStatus::Completed,
                        blocks: Vec::new(),
                        created_at: 1,
                        completed_at: Some(1),
                    },
                ),
            },
            command: Some(crate::AgentCommandIdentity {
                command: talos_types::IdempotentCommand::TurnSubmission,
                idempotency_key: "command-key".into(),
                request_id: "request-id".into(),
            }),
            automation_input: None,
            delivery_input: None,
            settlement: None,
        };
        let final_fact = AgentCommittedEvent {
            execution_purpose: crate::AgentExecutionPurpose::Turn,
            history_supplement: None,
            execution_model: None,
            cursor: AgentSessionEventCursor {
                session_id: "session".into(),
                generation: 2,
                offset: 11,
            },
            event: talos_agent_api::AgentEvent {
                identity,
                sequence: 6,
                occurred_at: 2,
                payload: talos_agent_api::AgentEventPayload::TurnCompleted(
                    talos_agent_api::AgentTurnCompleted {
                        stop_reason: talos_agent_api::AgentStopReason::EndTurn,
                    },
                ),
            },
            command: None,
            automation_input: None,
            delivery_input: None,
            settlement: Some(AgentExecutionSettlement::Finished {
                missing_registration: Some(talos_types::AutomationMode::Goal),
                metrics: Default::default(),
                memory_usage: vec![crate::AgentMemoryModelUsage {
                    request_id: "memory-request".into(),
                    model_ref: model,
                    usage: talos_types::TokenUsage {
                        input_tokens: 4,
                        output_tokens: 2,
                        total_tokens: 6,
                        ..Default::default()
                    },
                    completed_at: 2,
                    timezone: "UTC".into(),
                }],
            }),
        };
        let page = AgentSessionEventsResult {
            next_cursor: final_fact.cursor.clone(),
            events: vec![first, final_fact],
            active_turn: None,
            has_more: false,
        };
        assert_eq!(
            decode_page(encode_page(page.clone()).unwrap()).unwrap(),
            page
        );
    }

    #[test]
    fn replay_rejects_a_cursor_from_another_session() {
        let page = pb::AgentSessionEventsPage {
            events: vec![pb::AgentCommittedEvent {
                execution_purpose: 1,
                history_supplement: Vec::new(),
                cursor: Some(pb::AgentSessionEventCursor {
                    session_id: "other".into(),
                    generation: 0,
                    offset: 1,
                }),
                event: Some(
                    harness_pb::encode_event(talos_agent_api::AgentEvent {
                        identity: talos_agent_api::AgentTurnRef::new("session", "turn"),
                        sequence: 1,
                        occurred_at: 1,
                        payload: talos_agent_api::AgentEventPayload::TurnStarted(
                            talos_agent_api::AgentTurnStarted {},
                        ),
                    })
                    .unwrap(),
                ),
                ..Default::default()
            }],
            next_cursor: Some(pb::AgentSessionEventCursor {
                session_id: "session".into(),
                generation: 0,
                offset: 1,
            }),
            has_more: false,
            active_turn: None,
        };
        assert!(decode_page(page).is_err());
    }

    #[test]
    fn delivery_input_roundtrips_protobuf_and_defaults_absent_when_omitted() {
        let identity = talos_agent_api::AgentTurnRef::new("session", "turn");
        let message_event = AgentCommittedEvent {
            execution_purpose: crate::AgentExecutionPurpose::Turn,
            history_supplement: None,
            execution_model: None,
            cursor: AgentSessionEventCursor {
                session_id: "session".into(),
                generation: 1,
                offset: 10,
            },
            event: talos_agent_api::AgentEvent {
                identity: identity.clone(),
                sequence: 2,
                occurred_at: 1,
                payload: talos_agent_api::AgentEventPayload::MessageCompleted(
                    talos_agent_api::AgentMessage {
                        message_id: "delivery-1".into(),
                        turn_id: "turn".into(),
                        role: talos_agent_api::AgentMessageRole::User,
                        status: talos_agent_api::AgentMessageStatus::Completed,
                        blocks: Vec::new(),
                        created_at: 1,
                        completed_at: Some(1),
                    },
                ),
            },
            command: None,
            automation_input: None,
            delivery_input: Some("delivery-1".into()),
            settlement: None,
        };
        let encoded_json = serde_json::to_value(&message_event).unwrap();
        assert_eq!(encoded_json["deliveryInput"], "delivery-1");

        let mut absent = message_event.clone();
        absent.delivery_input = None;
        let absent_json = serde_json::to_value(&absent).unwrap();
        assert!(absent_json.get("deliveryInput").is_none());
        let decoded_absent: AgentCommittedEvent = serde_json::from_value(absent_json).unwrap();
        assert_eq!(decoded_absent.delivery_input, None);

        let page = AgentSessionEventsResult {
            next_cursor: message_event.cursor.clone(),
            events: vec![message_event.clone()],
            active_turn: None,
            has_more: false,
        };
        assert_eq!(
            decode_page(encode_page(page.clone()).unwrap()).unwrap(),
            page
        );

        let mut dual = message_event.clone();
        dual.automation_input = Some(talos_types::AutomationInputOrigin {
            message_id: "delivery-1".into(),
            origin: talos_types::AutomationTurnOrigin::Goal {
                goal_id: "goal-1".into(),
                objective_revision: 1,
            },
        });
        assert!(decode_page(
            encode_page(AgentSessionEventsResult {
                next_cursor: dual.cursor.clone(),
                events: vec![dual],
                active_turn: None,
                has_more: false,
            })
            .unwrap()
        )
        .is_err());

        let mut wrong_id = message_event.clone();
        wrong_id.delivery_input = Some("other-delivery".into());
        assert!(decode_page(
            encode_page(AgentSessionEventsResult {
                next_cursor: wrong_id.cursor.clone(),
                events: vec![wrong_id],
                active_turn: None,
                has_more: false,
            })
            .unwrap()
        )
        .is_err());

        let mut empty = message_event.clone();
        empty.delivery_input = Some("   ".into());
        assert!(decode_page(
            encode_page(AgentSessionEventsResult {
                next_cursor: empty.cursor.clone(),
                events: vec![empty],
                active_turn: None,
                has_more: false,
            })
            .unwrap()
        )
        .is_err());

        // Real Harness delivery MessageCompleted at sequence = 5 is valid.
        let mut harness_seq = message_event.clone();
        harness_seq.event.sequence = 5;
        assert!(decode_page(
            encode_page(AgentSessionEventsResult {
                next_cursor: harness_seq.cursor.clone(),
                events: vec![harness_seq],
                active_turn: None,
                has_more: false,
            })
            .unwrap()
        )
        .is_ok());

        // Sequence < 2 cannot carry delivery_input.
        let mut seq1 = message_event.clone();
        seq1.event.sequence = 1;
        assert!(decode_page(
            encode_page(AgentSessionEventsResult {
                next_cursor: seq1.cursor.clone(),
                events: vec![seq1],
                active_turn: None,
                has_more: false,
            })
            .unwrap()
        )
        .is_err());

        // Late steer MessageCompleted carrying delivery_input after an initial MessageCompleted is rejected.
        let ordinary_msg = AgentCommittedEvent {
            execution_purpose: crate::AgentExecutionPurpose::Turn,
            history_supplement: None,
            execution_model: None,
            cursor: AgentSessionEventCursor {
                session_id: "session".into(),
                generation: 1,
                offset: 9,
            },
            event: talos_agent_api::AgentEvent {
                identity,
                sequence: 2,
                occurred_at: 1,
                payload: talos_agent_api::AgentEventPayload::MessageCompleted(
                    talos_agent_api::AgentMessage {
                        message_id: "ordinary-msg".into(),
                        turn_id: "turn".into(),
                        role: talos_agent_api::AgentMessageRole::User,
                        status: talos_agent_api::AgentMessageStatus::Completed,
                        blocks: Vec::new(),
                        created_at: 1,
                        completed_at: Some(1),
                    },
                ),
            },
            command: None,
            automation_input: None,
            delivery_input: None,
            settlement: None,
        };
        let mut late_steer = message_event;
        late_steer.event.sequence = 3;
        late_steer.cursor.offset = 11;
        assert!(decode_page(
            encode_page(AgentSessionEventsResult {
                next_cursor: late_steer.cursor.clone(),
                events: vec![ordinary_msg, late_steer],
                active_turn: None,
                has_more: false,
            })
            .unwrap()
        )
        .is_err());
    }
}
