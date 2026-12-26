use super::*;
use futures_util::StreamExt;
use serde_json::json;
use std::time::Duration;

fn tool_loop_script() -> MockScript {
    serde_json::from_value(json!({
        "steps": [
            {
                "expect": { "model": "gpt-test", "user_contains": "run echo" },
                "response": {
                    "tool": { "id": "call_1", "name": "Bash", "arguments": { "command": "echo hi" } }
                }
            },
            {
                "expect": {
                    "model": "gpt-test",
                    "tool_call_id": "call_1",
                    "tool_result_contains": "hi"
                },
                "response": { "text": "completed: hi" }
            }
        ]
    }))
    .unwrap()
}

async fn run_chat_tool_loop(base_url: &str, tool_result: Option<&str>) -> (u16, Value, u16, Value) {
    let client = reqwest::Client::new();
    let url = format!("{base_url}/v1/chat/completions");
    let first = client
        .post(&url)
        .header("authorization", "Bearer SENTINEL_AUTH_SECRET")
        .json(&json!({
            "model": "gpt-test",
            "stream": false,
            "messages": [{ "role": "user", "content": "run echo" }]
        }))
        .send()
        .await
        .unwrap();
    let first_status = first.status().as_u16();
    let first_body: Value = first.json().await.unwrap();

    let mut messages = vec![
        json!({ "role": "user", "content": "run echo" }),
        json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": { "name": "Bash", "arguments": "{\"command\":\"echo hi\"}" }
            }]
        }),
    ];
    if let Some(result) = tool_result {
        messages.push(json!({
            "role": "tool",
            "tool_call_id": "call_1",
            "name": "Bash",
            "content": result
        }));
    }
    let second = client
        .post(&url)
        .header("authorization", "Bearer SENTINEL_AUTH_SECRET")
        .json(&json!({
            "model": "gpt-test",
            "stream": false,
            "messages": messages
        }))
        .send()
        .await
        .unwrap();
    let second_status = second.status().as_u16();
    let second_body: Value = second.json().await.unwrap();
    (first_status, first_body, second_status, second_body)
}

#[tokio::test]
async fn script_tool_loop_passes_and_rejects_missing_result_or_extra_call_without_leaking_sentinels(
) {
    let server = MockHttpServer::start_script(tool_loop_script())
        .await
        .unwrap();
    let (s1, b1, s2, b2) = run_chat_tool_loop(&server.url(), Some("hi")).await;
    assert_eq!(s1, 200);
    assert_eq!(b1["choices"][0]["message"]["tool_calls"][0]["id"], "call_1");
    assert_eq!(s2, 200);
    assert_eq!(b2["choices"][0]["message"]["content"], "completed: hi");
    assert_eq!(server.requests().len(), 2);
    server.shutdown().await.expect("script should pass");

    // Missing tool result fails without echoing auth secret, tool ID, or expected substrings.
    let missing = MockHttpServer::start_script(tool_loop_script())
        .await
        .unwrap();
    let (_, _, s2, b2) = run_chat_tool_loop(&missing.url(), None).await;
    assert_eq!(s2, 400);
    let err = missing.shutdown().await.unwrap_err();
    for text in [err.as_str(), &b2.to_string()] {
        assert!(text.contains("step #1 mismatch"), "{text}");
        assert!(!text.contains("SENTINEL_AUTH_SECRET"), "{text}");
        assert!(!text.contains("call_1"), "{text}");
    }

    // Extra request with sensitive query param does not echo query param or path.
    let extra = MockHttpServer::start_script(tool_loop_script())
        .await
        .unwrap();
    let _ = run_chat_tool_loop(&extra.url(), Some("hi")).await;
    let extra_resp = reqwest::Client::new()
        .post(extra.url_with_path("/v1/chat/completions?api_key=SENTINEL_QUERY_SECRET"))
        .header("x-api-key", "SENTINEL_HEADER_SECRET")
        .json(&json!({ "model": "SENTINEL_MODEL", "messages": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(extra_resp.status().as_u16(), 400);
    let extra_body = extra_resp.text().await.unwrap();
    let err = extra.shutdown().await.unwrap_err();
    for text in [err.as_str(), extra_body.as_str()] {
        assert!(text.contains("unexpected extra request #2"), "{text}");
        assert!(!text.contains("SENTINEL_QUERY_SECRET"), "{text}");
        assert!(!text.contains("SENTINEL_HEADER_SECRET"), "{text}");
        assert!(!text.contains("SENTINEL_MODEL"), "{text}");
    }
}

#[tokio::test]
async fn script_sanitizes_model_mismatch_and_invalid_json_and_rejects_unknown_fields() {
    // Unknown field in expect or response must fail deserialization.
    let unknown_expect = serde_json::from_value::<MockScript>(json!({
        "steps": [{ "expect": { "typo_field": "x" }, "response": { "text": "ok" } }]
    }));
    assert!(unknown_expect.is_err());
    let unknown_response = serde_json::from_value::<ScriptResponse>(json!({ "typo": 1 }));
    assert!(unknown_response.is_err());

    let script: MockScript = serde_json::from_value(json!({
        "steps": [
            { "expect": { "model": "expected-model" }, "response": { "text": "ok" } },
            { "expect": { "model": "expected-model" }, "response": { "text": "ok" } }
        ]
    }))
    .unwrap();
    let server = MockHttpServer::start_script(script).await.unwrap();
    let client = reqwest::Client::new();
    let url = server.url_with_path("/v1/chat/completions");

    let r1 = client
        .post(&url)
        .json(&json!({ "model": "SENTINEL_ACTUAL_MODEL", "messages": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status().as_u16(), 400);
    let b1 = r1.text().await.unwrap();
    assert!(!b1.contains("SENTINEL_ACTUAL_MODEL"), "{b1}");
    assert!(!b1.contains("expected-model"), "{b1}");

    let r2 = client
        .post(&url)
        .body("not-json-SENTINEL_RAW_BODY")
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status().as_u16(), 400);
    let b2 = r2.text().await.unwrap();
    assert!(!b2.contains("SENTINEL_RAW_BODY"), "{b2}");

    let err = server.shutdown().await.unwrap_err();
    assert!(!err.contains("SENTINEL_ACTUAL_MODEL"), "{err}");
    assert!(!err.contains("SENTINEL_RAW_BODY"), "{err}");
}

#[tokio::test]
async fn held_stream_cancellation_truncated_errors_headers_and_numeric_status() {
    let script: MockScript = serde_json::from_value(json!({
        "steps": [
            {
                "expect": { "model": "gpt-test" },
                "response": { "text": "partial", "wait_for_disconnect": true }
            },
            {
                "expect": { "model": "gpt-test" },
                "response": { "text": "cut", "truncate": true }
            },
            {
                "expect": { "model": "gpt-test" },
                "response": {
                    "status": 429,
                    "json": { "error": { "message": "rate limited" } },
                    "headers": { "x-request-id": "fixture-http-429" }
                }
            },
            {
                "expect": { "model": "gpt-test" },
                "response": {
                    "status": 529,
                    "json": { "error": { "message": "overloaded" } },
                    "headers": { "x-request-id": "fixture-http-529" }
                }
            },
            {
                "expect": { "model": "gpt-test" },
                "response": {
                    "status": 402,
                    "chunks": [
                        { "delay_ms": 10, "data": "raw-1-" },
                        { "delay_ms": 10, "data": "raw-2" }
                    ],
                    "content_type": "text/plain",
                    "headers": { "x-request-id": "fixture-http-402" }
                }
            }
        ]
    }))
    .unwrap();
    let server = MockHttpServer::start_script(script).await.unwrap();
    let client = reqwest::Client::new();
    let url = server.url_with_path("/v1/chat/completions");

    // 1. Held stream cancelled after observing the request.
    let mut held_stream = client
        .post(&url)
        .json(&json!({ "model": "gpt-test", "stream": true, "messages": [] }))
        .send()
        .await
        .unwrap()
        .bytes_stream();
    server
        .wait_for_request(1, Duration::from_secs(2))
        .await
        .unwrap();
    let first_chunk = held_stream.next().await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&first_chunk).contains("partial"));
    drop(held_stream);

    // 2. Truncated stream fails when drained.
    let mut trunc_stream = client
        .post(&url)
        .json(&json!({ "model": "gpt-test", "stream": true, "messages": [] }))
        .send()
        .await
        .unwrap()
        .bytes_stream();
    let mut saw_err = false;
    while let Some(item) = trunc_stream.next().await {
        if item.is_err() {
            saw_err = true;
            break;
        }
    }
    assert!(saw_err, "truncated response should fail stream");

    // 3. Controlled 429 includes default retry-after: 0 and custom header.
    let err_429 = client
        .post(&url)
        .json(&json!({ "model": "gpt-test", "messages": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(err_429.status().as_u16(), 429);
    assert_eq!(err_429.headers()["retry-after"], "0");
    assert_eq!(err_429.headers()["x-request-id"], "fixture-http-429");

    // 4. Non-whitelisted status 529 is preserved (not rewritten to 500).
    let err_529 = client
        .post(&url)
        .json(&json!({ "model": "gpt-test", "messages": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(err_529.status().as_u16(), 529);
    assert_eq!(err_529.headers()["x-request-id"], "fixture-http-529");

    // 5. Status 402 + raw chunks + custom content_type + custom header.
    let raw_402 = client
        .post(&url)
        .json(&json!({ "model": "gpt-test", "messages": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(raw_402.status().as_u16(), 402);
    assert_eq!(raw_402.headers()["content-type"], "text/plain");
    assert_eq!(raw_402.headers()["x-request-id"], "fixture-http-402");
    assert_eq!(raw_402.text().await.unwrap(), "raw-1-raw-2");

    server.shutdown().await.expect("all 5 steps should verify");

    // CR/LF header injection in reply is rejected cleanly as 400.
    let bad_reply: ScriptResponse = serde_json::from_value(json!({
        "text": "ok",
        "headers": { "x-bad": "a\r\nb" }
    }))
    .unwrap();
    let mock = bad_reply.to_mock_response("/v1/chat/completions", &json!({}));
    assert_eq!(mock.status, "400 Bad Request");
}

#[tokio::test]
async fn concurrent_servers_and_dynamic_rust_handler_are_isolated_and_post_only() {
    let server_a = MockHttpServer::start_with_handler(|path, body| {
        let reply: ScriptResponse =
            serde_json::from_value(json!({ "text": format!("a:{path}") })).unwrap();
        reply.to_mock_response(path, body)
    })
    .await;
    let server_b = MockHttpServer::start_with_handler(|path, body| {
        let reply: ScriptResponse =
            serde_json::from_value(json!({ "text": format!("b:{path}") })).unwrap();
        reply.to_mock_response(path, body)
    })
    .await;

    let client = reqwest::Client::new();
    // Non-POST to dynamic handler returns 405 without invoking handler or recording request.
    let get_resp = client
        .get(server_a.url_with_path("/v1/chat/completions"))
        .send()
        .await
        .unwrap();
    assert_eq!(get_resp.status().as_u16(), 405);
    assert_eq!(server_a.requests().len(), 0);

    let (resp_a, resp_b) = tokio::join!(
        client
            .post(server_a.url_with_path("/v1/chat/completions"))
            .json(&json!({ "model": "m", "messages": [] }))
            .send(),
        client
            .post(server_b.url_with_path("/v1/messages"))
            .json(&json!({ "model": "m", "messages": [] }))
            .send(),
    );
    let body_a: Value = resp_a.unwrap().json().await.unwrap();
    let body_b: Value = resp_b.unwrap().json().await.unwrap();
    assert_eq!(
        body_a["choices"][0]["message"]["content"],
        "a:/v1/chat/completions"
    );
    assert_eq!(body_b["content"][0]["text"], "b:/v1/messages");
    assert_eq!(server_a.requests().len(), 1);
    assert_eq!(server_b.requests().len(), 1);
}

#[tokio::test]
async fn messages_matching_rejects_false_positives_and_matches_decoded_structured_text() {
    let client = reqwest::Client::new();

    // 1. User message containing only tool_result must NOT satisfy user_contains.
    let script_user: MockScript = serde_json::from_value(json!({
        "steps": [{ "expect": { "user_contains": "hello" }, "response": { "text": "ok" } }]
    }))
    .unwrap();
    let s1 = MockHttpServer::start_script(script_user).await.unwrap();
    let r1 = client
        .post(s1.url_with_path("/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "messages": [{
                "role": "user",
                "content": [{ "type": "tool_result", "tool_use_id": "call_1", "content": "hello" }]
            }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status().as_u16(), 400);
    assert!(s1.shutdown().await.is_err());

    // 2. Inverted roles (user tool_use + assistant tool_result) must NOT satisfy tool_call_id.
    let script_roles: MockScript = serde_json::from_value(json!({
        "steps": [{
            "expect": { "tool_call_id": "call_1", "tool_result_contains": "ok" },
            "response": { "text": "ok" }
        }]
    }))
    .unwrap();
    let s2 = MockHttpServer::start_script(script_roles).await.unwrap();
    let r2 = client
        .post(s2.url_with_path("/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "messages": [
                { "role": "user", "content": [{ "type": "tool_use", "id": "call_1", "name": "Bash", "input": {} }] },
                { "role": "assistant", "content": [{ "type": "tool_result", "tool_use_id": "call_1", "content": "ok" }] }
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status().as_u16(), 400);
    assert!(s2.shutdown().await.is_err());

    // 3. Decoded quotes and newlines match in structured user and tool_result content.
    let script_decoded: MockScript = serde_json::from_value(json!({
        "steps": [{
            "expect": {
                "user_contains": "line1\n\"quoted\"",
                "tool_call_id": "call_1",
                "tool_result_contains": "out\n\"val\""
            },
            "response": { "text": "matched" }
        }]
    }))
    .unwrap();
    let s3 = MockHttpServer::start_script(script_decoded).await.unwrap();
    let r3 = client
        .post(s3.url_with_path("/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "messages": [
                { "role": "user", "content": [{ "type": "text", "text": "line1\n\"quoted\"" }] },
                { "role": "assistant", "content": [{ "type": "tool_use", "id": "call_1", "name": "Bash", "input": {} }] },
                { "role": "user", "content": [{
                    "type": "tool_result",
                    "tool_use_id": "call_1",
                    "content": [{ "type": "text", "text": "out\n\"val\"" }]
                }] }
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status().as_u16(), 200);
    s3.shutdown()
        .await
        .expect("decoded structured text should match");
}

#[tokio::test]
async fn start_script_rejects_invalid_status_and_async_handler_does_not_retain_requests() {
    let invalid_script: MockScript = serde_json::from_value(json!({
        "steps": [{ "response": { "status": 999, "text": "bad" } }]
    }))
    .unwrap();
    let err = MockHttpServer::start_script(invalid_script)
        .await
        .err()
        .expect("status 999 must be rejected");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

    let server = MockHttpServer::start_on_with_async_handler(
        LOOPBACK_EPHEMERAL,
        |path, _headers, body| async move {
            let reply: ScriptResponse = serde_json::from_value(json!({ "text": "ok" })).unwrap();
            Some(reply.to_mock_response(&path, &body))
        },
    )
    .await
    .unwrap();
    let resp = reqwest::Client::new()
        .post(server.url_with_path("/v1/chat/completions"))
        .header("authorization", "Bearer SENTINEL_DO_NOT_RETAIN")
        .json(&json!({ "model": "m", "messages": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert!(server.raw_requests().is_empty());
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn raw_server_shutdown_unblocks_held_wait_for_disconnect_reply() {
    let server = MockHttpServer::start(vec![MockResponse::sse("x").wait_for_disconnect()]).await;

    let mut response = reqwest::Client::new()
        .post(server.url_with_path("/v1/chat/completions"))
        .json(&json!({ "model": "gpt-test", "stream": true, "messages": [] }))
        .send()
        .await
        .unwrap();

    let first = response
        .chunk()
        .await
        .unwrap()
        .expect("held stream should yield initial byte");
    assert_eq!(first.as_ref(), b"x");

    // Keep `response` alive across shutdown; shutdown must not hang waiting for disconnect.
    let result = tokio::time::timeout(Duration::from_millis(500), server.shutdown())
        .await
        .expect("raw server shutdown should not hang on held wait_for_disconnect reply");
    assert!(result.is_ok(), "{result:?}");

    // Server closed the connection when shutting down.
    let next = tokio::time::timeout(Duration::from_millis(500), response.chunk())
        .await
        .expect("client should observe server close")
        .unwrap();
    assert!(next.is_none(), "expected EOF after shutdown, got {next:?}");
}
