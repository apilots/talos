//! Minimal JSON script and reply format for Chat Completions, Responses, and Messages.

use crate::MockResponse;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Protocol {
    Chat,
    Responses,
    Messages,
}

impl Protocol {
    pub(crate) fn from_path(path: &str) -> Option<Self> {
        let path_only = path.split('?').next().unwrap_or(path);
        if path_only.ends_with("/chat/completions") {
            Some(Self::Chat)
        } else if path_only.ends_with("/responses") {
            Some(Self::Responses)
        } else if path_only.ends_with("/messages") {
            Some(Self::Messages)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockScript {
    pub steps: Vec<ScriptStep>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptStep {
    #[serde(default)]
    pub expect: RequestExpectation,
    pub response: ScriptResponse,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestExpectation {
    pub model: Option<String>,
    pub user_contains: Option<String>,
    pub tool_call_id: Option<String>,
    pub tool_result_contains: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallReply {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireChunk {
    #[serde(default)]
    pub delay_ms: u64,
    pub data: String,
}

/// Shared reply shape used by both static scripts and `mockllm --stdio`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptResponse {
    pub status: Option<u16>,
    pub text: Option<String>,
    pub tool: Option<ToolCallReply>,
    pub json: Option<Value>,
    pub sse: Option<Vec<Value>>,
    pub chunks: Option<Vec<WireChunk>>,
    pub content_type: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    pub delay_ms: Option<u64>,
    #[serde(default)]
    pub wait_for_disconnect: bool,
    #[serde(default)]
    pub truncate: bool,
}

impl RequestExpectation {
    pub(crate) fn check(&self, method: &str, path: &str, body: &Value) -> Result<(), &'static str> {
        let Some(protocol) = Protocol::from_path(path) else {
            return Err("unsupported route");
        };
        if method != "POST" {
            return Err("unsupported method");
        }
        if let Some(expected_model) = &self.model {
            if body.get("model").and_then(Value::as_str) != Some(expected_model.as_str()) {
                return Err("field 'model' mismatch");
            }
        }
        let items = history_items(body, protocol);
        if let Some(needle) = &self.user_contains {
            if !has_user_text(items, needle) {
                return Err("field 'user_contains' mismatch");
            }
        }
        if self.tool_call_id.is_some() || self.tool_result_contains.is_some() {
            check_tool_result(
                items,
                protocol,
                self.tool_call_id.as_deref(),
                self.tool_result_contains.as_deref(),
            )?;
        }
        Ok(())
    }
}

impl ScriptResponse {
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        let code = self.status.unwrap_or(200);
        if !(100..=599).contains(&code) {
            return Err("invalid HTTP status code");
        }
        if self.content_type.as_deref().is_some_and(has_crlf) {
            return Err("invalid content-type header");
        }
        for (name, value) in &self.headers {
            if name.is_empty() || has_crlf(name) || has_crlf(value) || name.contains(':') {
                return Err("invalid response header");
            }
        }
        Ok(())
    }

    /// Render this reply into a [`MockResponse`] for the given request path and JSON body.
    pub fn to_mock_response(&self, path: &str, body: &Value) -> MockResponse {
        if let Err(msg) = self.validate() {
            return invalid_reply_response(msg);
        }
        let code = self.status.unwrap_or(200);
        let status = format_status_line(code);
        let delay = Duration::from_millis(self.delay_ms.unwrap_or(0));
        let protocol = Protocol::from_path(path).unwrap_or(Protocol::Chat);

        let mut reply = if let Some(chunks) = &self.chunks {
            let ct = self.content_type.as_deref().unwrap_or("application/json");
            let wire = chunks
                .iter()
                .map(|c| (Duration::from_millis(c.delay_ms), c.data.clone()))
                .collect();
            MockResponse::status(status, ct, "").with_chunks(wire)
        } else if let Some(events) = &self.sse {
            self.format_sse_events(status, protocol, events, delay)
        } else if let Some(json_body) = &self.json {
            MockResponse::status(status, "application/json", "")
                .with_chunks(vec![(delay, json_body.to_string())])
        } else if self.tool.is_some() || self.text.is_some() {
            self.render_high_level(status, protocol, body, delay)
        } else {
            let fallback = if code >= 400 {
                json!({"error": {"message": "scripted mock error", "type": "mock_error"}})
                    .to_string()
            } else {
                "{}".to_owned()
            };
            MockResponse::status(status, "application/json", "")
                .with_chunks(vec![(delay, fallback)])
        };

        for (name, value) in &self.headers {
            reply = reply.with_header(name.clone(), value.clone());
        }
        if self.truncate {
            reply = reply.with_missing_bytes(64);
        }
        if self.wait_for_disconnect {
            reply = reply.wait_for_disconnect();
        }
        reply
    }

    fn render_high_level(
        &self,
        status: String,
        protocol: Protocol,
        body: &Value,
        delay: Duration,
    ) -> MockResponse {
        let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
        let model = body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("mock-model");
        let text = self.text.as_deref();
        let tool = self.tool.as_ref();

        if !stream {
            let payload = match (protocol, tool) {
                (Protocol::Chat, Some(call)) => json!({
                    "id": "chatcmpl-mock", "object": "chat.completion", "created": 1, "model": model,
                    "choices": [{"index": 0, "message": {
                        "role": "assistant", "content": text,
                        "tool_calls": [{"id": call.id, "type": "function", "function": {
                            "name": call.name, "arguments": args_string(&call.arguments)
                        }}]
                    }, "finish_reason": "tool_calls"}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
                }),
                (Protocol::Chat, None) => json!({
                    "id": "chatcmpl-mock", "object": "chat.completion", "created": 1, "model": model,
                    "choices": [{"index": 0, "message": {
                        "role": "assistant", "content": text.unwrap_or_default()
                    }, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
                }),
                (Protocol::Responses, Some(call)) => json!({
                    "id": "resp_mock", "object": "response", "status": "completed", "model": model,
                    "output": [{"type": "function_call", "id": format!("fc_{}", call.id),
                        "call_id": call.id, "name": call.name, "arguments": args_string(&call.arguments)}],
                    "usage": {"input_tokens": 10, "output_tokens": 5, "total_tokens": 15}
                }),
                (Protocol::Responses, None) => {
                    let t = text.unwrap_or_default();
                    json!({
                        "id": "resp_mock", "object": "response", "status": "completed", "model": model,
                        "output": [{"type": "message", "id": "msg_mock", "role": "assistant",
                            "content": [{"type": "output_text", "text": t}]}],
                        "output_text": t,
                        "usage": {"input_tokens": 10, "output_tokens": 5, "total_tokens": 15}
                    })
                }
                (Protocol::Messages, Some(call)) => json!({
                    "id": "msg_mock", "type": "message", "role": "assistant", "model": model,
                    "content": [{"type": "tool_use", "id": call.id, "name": call.name,
                        "input": args_object(&call.arguments)}],
                    "stop_reason": "tool_use",
                    "usage": {"input_tokens": 10, "output_tokens": 5}
                }),
                (Protocol::Messages, None) => json!({
                    "id": "msg_mock", "type": "message", "role": "assistant", "model": model,
                    "content": [{"type": "text", "text": text.unwrap_or_default()}],
                    "stop_reason": "end_turn",
                    "usage": {"input_tokens": 10, "output_tokens": 5}
                }),
            };
            return MockResponse::status(status, "application/json", "")
                .with_chunks(vec![(delay, payload.to_string())]);
        }

        // Held or truncated streams stop after the last content delta with no terminal events.
        let incomplete = self.truncate || self.wait_for_disconnect;
        let mut events = match (protocol, tool) {
            (Protocol::Chat, Some(call)) => vec![json!({
                "id": "chatcmpl-mock", "object": "chat.completion.chunk", "created": 1, "model": model,
                "choices": [{"index": 0, "delta": {"role": "assistant", "tool_calls": [{
                    "index": 0, "id": call.id, "type": "function",
                    "function": {"name": call.name, "arguments": args_string(&call.arguments)}
                }]}, "finish_reason": null}]
            })],
            (Protocol::Chat, None) => vec![json!({
                "id": "chatcmpl-mock", "object": "chat.completion.chunk", "created": 1, "model": model,
                "choices": [{"index": 0, "delta": {"role": "assistant", "content": text.unwrap_or_default()},
                    "finish_reason": null}]
            })],
            (Protocol::Responses, Some(call)) => {
                let args = args_string(&call.arguments);
                vec![
                    json!({"type": "response.output_item.added", "output_index": 0,
                        "item": {"type": "function_call", "id": format!("fc_{}", call.id),
                            "call_id": call.id, "name": call.name, "arguments": ""}}),
                    json!({"type": "response.function_call_arguments.delta", "output_index": 0, "delta": args}),
                ]
            }
            (Protocol::Responses, None) => vec![
                json!({"type": "response.output_item.added", "output_index": 0,
                    "item": {"type": "message", "id": "msg_mock", "role": "assistant", "content": []}}),
                json!({"type": "response.output_text.delta", "output_index": 0, "delta": text.unwrap_or_default()}),
            ],
            (Protocol::Messages, Some(call)) => vec![
                json!({"type": "message_start", "message": {"id": "msg_mock", "type": "message",
                    "role": "assistant", "model": model, "content": [],
                    "usage": {"input_tokens": 10, "output_tokens": 0}}}),
                json!({"type": "content_block_start", "index": 0,
                    "content_block": {"type": "tool_use", "id": call.id, "name": call.name, "input": {}}}),
                json!({"type": "content_block_delta", "index": 0,
                    "delta": {"type": "input_json_delta", "partial_json": args_string(&call.arguments)}}),
            ],
            (Protocol::Messages, None) => vec![
                json!({"type": "message_start", "message": {"id": "msg_mock", "type": "message",
                    "role": "assistant", "model": model, "content": [],
                    "usage": {"input_tokens": 10, "output_tokens": 0}}}),
                json!({"type": "content_block_start", "index": 0,
                    "content_block": {"type": "text", "text": ""}}),
                json!({"type": "content_block_delta", "index": 0,
                    "delta": {"type": "text_delta", "text": text.unwrap_or_default()}}),
            ],
        };

        if !incomplete {
            match (protocol, tool) {
                (Protocol::Chat, Some(_)) => events.push(json!({
                    "id": "chatcmpl-mock", "object": "chat.completion.chunk", "created": 1, "model": model,
                    "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
                })),
                (Protocol::Chat, None) => events.push(json!({
                    "id": "chatcmpl-mock", "object": "chat.completion.chunk", "created": 1, "model": model,
                    "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
                })),
                (Protocol::Responses, Some(call)) => {
                    let item = json!({"type": "function_call", "id": format!("fc_{}", call.id),
                        "call_id": call.id, "name": call.name, "arguments": args_string(&call.arguments)});
                    events.push(
                        json!({"type": "response.output_item.done", "output_index": 0, "item": item}),
                    );
                    events.push(json!({"type": "response.completed", "response": {
                        "id": "resp_mock", "status": "completed", "model": model, "output": [item],
                        "usage": {"input_tokens": 10, "output_tokens": 5, "total_tokens": 15}
                    }}));
                }
                (Protocol::Responses, None) => {
                    let item = json!({"type": "message", "id": "msg_mock", "role": "assistant",
                        "content": [{"type": "output_text", "text": text.unwrap_or_default()}]});
                    events.push(
                        json!({"type": "response.output_item.done", "output_index": 0, "item": item}),
                    );
                    events.push(json!({"type": "response.completed", "response": {
                        "id": "resp_mock", "status": "completed", "model": model, "output": [item],
                        "usage": {"input_tokens": 10, "output_tokens": 5, "total_tokens": 15}
                    }}));
                }
                (Protocol::Messages, call) => {
                    let stop_reason = if call.is_some() { "tool_use" } else { "end_turn" };
                    events.push(json!({"type": "content_block_stop", "index": 0}));
                    events.push(json!({"type": "message_delta",
                        "delta": {"stop_reason": stop_reason}, "usage": {"output_tokens": 5}}));
                    events.push(json!({"type": "message_stop"}));
                }
            }
        }

        self.format_sse_events(status, protocol, &events, delay)
    }

    fn format_sse_events(
        &self,
        status: String,
        protocol: Protocol,
        events: &[Value],
        delay: Duration,
    ) -> MockResponse {
        let mut chunks: Vec<(Duration, String)> = events
            .iter()
            .map(|event| {
                let wire = match (protocol, event.get("type").and_then(Value::as_str)) {
                    (Protocol::Responses | Protocol::Messages, Some(kind)) => {
                        format!("event: {kind}\ndata: {event}\n\n")
                    }
                    _ => format!("data: {event}\n\n"),
                };
                (delay, wire)
            })
            .collect();
        if protocol == Protocol::Chat && !self.truncate && !self.wait_for_disconnect {
            chunks.push((Duration::ZERO, "data: [DONE]\n\n".to_owned()));
        }
        MockResponse::status(status, "text/event-stream", "").with_chunks(chunks)
    }
}

fn invalid_reply_response(message: &str) -> MockResponse {
    let body = json!({"error": {"message": message, "type": "mock_reply_error"}}).to_string();
    MockResponse::status("400 Bad Request", "application/json", body)
}

fn has_crlf(value: &str) -> bool {
    value.bytes().any(|b| b == b'\r' || b == b'\n')
}

fn history_items(body: &Value, protocol: Protocol) -> &[Value] {
    let key = if protocol == Protocol::Responses {
        "input"
    } else {
        "messages"
    };
    body.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn has_user_text(items: &[Value], needle: &str) -> bool {
    items.iter().any(|item| {
        item.get("role").and_then(Value::as_str) == Some("user")
            && content_has_text(item.get("content"), needle)
    })
}

/// Match decoded text inside a plain string or text/input_text/output_text content blocks.
fn content_has_text(value: Option<&Value>, needle: &str) -> bool {
    match value {
        Some(Value::String(text)) => text.contains(needle),
        Some(Value::Array(blocks)) => blocks.iter().any(|block| {
            matches!(
                block.get("type").and_then(Value::as_str),
                Some("text" | "input_text" | "output_text")
            ) && block
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(|text| text.contains(needle))
        }),
        _ => false,
    }
}

fn check_tool_result(
    items: &[Value],
    protocol: Protocol,
    call_id: Option<&str>,
    contains: Option<&str>,
) -> Result<(), &'static str> {
    let (a_idx, t_idx) = match protocol {
        Protocol::Chat => (
            call_id.and_then(|id| {
                items.iter().position(|m| {
                    m.get("role").and_then(Value::as_str) == Some("assistant")
                        && m.get("tool_calls")
                            .and_then(Value::as_array)
                            .is_some_and(|cs| {
                                cs.iter()
                                    .any(|c| c.get("id").and_then(Value::as_str) == Some(id))
                            })
                })
            }),
            items.iter().position(|m| {
                m.get("role").and_then(Value::as_str) == Some("tool")
                    && call_id
                        .is_none_or(|id| m.get("tool_call_id").and_then(Value::as_str) == Some(id))
                    && contains.is_none_or(|n| content_has_text(m.get("content"), n))
            }),
        ),
        Protocol::Responses => (
            call_id.and_then(|id| {
                items.iter().position(|m| {
                    m.get("type").and_then(Value::as_str) == Some("function_call")
                        && m.get("call_id").and_then(Value::as_str) == Some(id)
                })
            }),
            items.iter().position(|m| {
                m.get("type").and_then(Value::as_str) == Some("function_call_output")
                    && call_id.is_none_or(|id| m.get("call_id").and_then(Value::as_str) == Some(id))
                    && contains.is_none_or(|n| content_has_text(m.get("output"), n))
            }),
        ),
        Protocol::Messages => {
            let a_idx = call_id.and_then(|id| {
                items.iter().position(|m| {
                    m.get("role").and_then(Value::as_str) == Some("assistant")
                        && m.get("content")
                            .and_then(Value::as_array)
                            .is_some_and(|bs| {
                                bs.iter().any(|b| {
                                    b.get("type").and_then(Value::as_str) == Some("tool_use")
                                        && b.get("id").and_then(Value::as_str) == Some(id)
                                })
                            })
                })
            });
            let t_idx = items.iter().position(|m| {
                m.get("role").and_then(Value::as_str) == Some("user")
                    && m.get("content")
                        .and_then(Value::as_array)
                        .is_some_and(|bs| {
                            bs.iter().any(|b| {
                                b.get("type").and_then(Value::as_str) == Some("tool_result")
                                    && call_id.is_none_or(|id| {
                                        b.get("tool_use_id").and_then(Value::as_str) == Some(id)
                                    })
                                    && contains
                                        .is_none_or(|n| content_has_text(b.get("content"), n))
                            })
                        })
            });
            (a_idx, t_idx)
        }
    };
    match (call_id, a_idx, t_idx) {
        (Some(_), None, _) => Err("missing assistant tool call"),
        (_, _, None) => Err("missing matching tool result"),
        (Some(_), Some(a), Some(t)) if t <= a => Err("tool result appeared before tool call"),
        _ => Ok(()),
    }
}

fn args_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "{}".to_owned(),
        other => other.to_string(),
    }
}

fn args_object(value: &Value) -> Value {
    match value {
        Value::Object(_) => value.clone(),
        Value::String(s) => serde_json::from_str(s).unwrap_or_else(|_| json!({})),
        _ => json!({}),
    }
}

fn format_status_line(code: u16) -> String {
    let reason = match code {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        529 => "Overloaded",
        _ => "Status",
    };
    format!("{code} {reason}")
}
