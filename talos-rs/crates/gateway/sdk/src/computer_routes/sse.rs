//! SSE byte-stream parser for remote timeline subscriptions.

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use talos_agent_api::TimelineSubscriptionMessage;
use talos_app_protocol::events::{SubscriptionTerminatedEvent, SubscriptionTerminatedReason};
use talos_error::{ErrorCode, TalosError};

use super::transport::RemoteSseByteStream;

/// Parse an SSE byte stream into `TimelineSubscriptionMessage` items, terminating
/// cleanly on EOF, decode failure, or oversized frame.
pub fn parse_sse_byte_stream(
    stream: RemoteSseByteStream,
) -> impl Stream<Item = TimelineSubscriptionMessage> + Send + 'static {
    futures_util::stream::unfold(Some((stream, Vec::<u8>::new())), |state| async move {
        let (mut stream, mut pending) = state?;
        loop {
            let delimiter = pending
                .windows(2)
                .position(|bytes| bytes == b"\n\n")
                .map(|index| (index, 2))
                .or_else(|| {
                    pending
                        .windows(4)
                        .position(|bytes| bytes == b"\r\n\r\n")
                        .map(|index| (index, 4))
                });
            let Some((end, delim_len)) = delimiter else {
                match stream.next().await {
                    Some(Ok(chunk)) => {
                        pending.extend_from_slice(&chunk);
                        if pending.len() > 16 * 1024 * 1024 {
                            return Some((
                                closed_interrupted(
                                    ErrorCode::InvalidRequest,
                                    "SSE event frame exceeded maximum buffer size.",
                                ),
                                None,
                            ));
                        }
                        continue;
                    }
                    Some(Err(err)) => {
                        let closed = SubscriptionTerminatedEvent {
                            reason: SubscriptionTerminatedReason::Interrupted,
                            message: err.message.clone(),
                            error: Some(TalosError::from(err).to_api_error()),
                        };
                        return Some((TimelineSubscriptionMessage::Closed(Box::new(closed)), None));
                    }
                    None => {
                        return Some((
                            closed_interrupted(
                                ErrorCode::ServiceUnavailable,
                                "Remote timeline closed without a termination event.",
                            ),
                            None,
                        ));
                    }
                }
            };
            let frame_bytes: Vec<u8> = pending.drain(..end + delim_len).collect();
            let Ok(frame) = String::from_utf8(frame_bytes) else {
                return Some((
                    closed_interrupted(ErrorCode::InvalidRequest, "Malformed UTF-8 in SSE frame."),
                    None,
                ));
            };
            let mut name = "message";
            let mut data = Vec::new();
            for line in frame.lines() {
                if let Some(value) = line.strip_prefix("event:") {
                    name = value.trim_start();
                } else if let Some(value) = line.strip_prefix("data:") {
                    data.push(value.strip_prefix(' ').unwrap_or(value));
                }
            }
            if data.is_empty() {
                continue;
            }
            let data = data.join("\n");
            let parsed =
                match name {
                    "messageQueue/changed" => serde_json::from_str(&data)
                        .map(TimelineSubscriptionMessage::MessageQueueChanged),
                    "automation/changed" => serde_json::from_str(&data)
                        .map(TimelineSubscriptionMessage::AutomationChanged),
                    "subscription/terminated" => {
                        serde_json::from_str(&data).map(TimelineSubscriptionMessage::Closed)
                    }
                    "session/activeTurnChanged" => serde_json::from_str(&data)
                        .map(TimelineSubscriptionMessage::ActiveTurnChanged),
                    _ => serde_json::from_str(&data).map(TimelineSubscriptionMessage::Event),
                };
            match parsed {
                Ok(msg) => {
                    let finished = matches!(msg, TimelineSubscriptionMessage::Closed(_));
                    return Some((msg, (!finished).then_some((stream, pending))));
                }
                Err(err) => {
                    return Some((
                        closed_interrupted(
                            ErrorCode::InvalidRequest,
                            &format!("Failed to decode SSE frame: {err}"),
                        ),
                        None,
                    ));
                }
            }
        }
    })
}

fn closed_interrupted(code: ErrorCode, message: &str) -> TimelineSubscriptionMessage {
    TimelineSubscriptionMessage::Closed(Box::new(SubscriptionTerminatedEvent {
        reason: SubscriptionTerminatedReason::Interrupted,
        message: message.to_string(),
        error: Some(TalosError::new(code, message).to_api_error()),
    }))
}

#[allow(dead_code)]
fn _assert_chunk_type(_: Bytes) {}
