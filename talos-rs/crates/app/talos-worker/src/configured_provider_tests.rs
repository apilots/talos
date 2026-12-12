use std::time::Duration;
use talos_config::Config;
use talos_llm_provider::{ChatRequest, ModelBlockDelta, ModelBlockStreamEvent, ReasoningEffort};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

async fn read_request(socket: &mut TcpStream) -> (String, serde_json::Value) {
    let mut bytes = Vec::new();
    let body_start = loop {
        let mut chunk = [0_u8; 4096];
        let read = socket.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0);
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(index) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            break index + 4;
        }
    };
    let headers = String::from_utf8(bytes[..body_start].to_vec()).unwrap();
    let length: usize = headers
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|value| value.trim().parse().unwrap())
        })
        .unwrap();
    while bytes.len() < body_start + length {
        let mut chunk = [0_u8; 4096];
        let read = socket.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0);
        bytes.extend_from_slice(&chunk[..read]);
    }
    let body: serde_json::Value =
        serde_json::from_slice(&bytes[body_start..body_start + length]).unwrap();
    (headers, body)
}

#[tokio::test]
async fn custom_protocol_sends_session_thinking_controls_without_auth() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for _ in 0..6 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (headers, body) = read_request(&mut socket).await;
            requests.push((headers, body));
            let body = r#"{"model":"model","choices":[{"message":{"role":"assistant","content":"OK"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#;
            let response = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            socket.write_all(response.as_bytes()).await.unwrap();
        }
        requests
    });
    let mut config = Config::default();
    config.worker.llm = serde_json::from_value(serde_json::json!({
        "provider":"llm-gateway", "model":"model", "custom_providers":{
            "llm-gateway":{"name":"LLM Gateway","protocol":"chat","base_url":url,"models":[{"id":"model","reasoning":true,"request_parameters":{"chat_template_kwargs":{"enable_thinking":true,"other":7}}}]}
        }
    })).unwrap();
    for (efforts, static_effort) in [
        (None, None),
        (Some(vec![]), None),
        (
            Some(vec![ReasoningEffort::Light, ReasoningEffort::Medium]),
            Some("light"),
        ),
    ] {
        let model = &mut config
            .worker
            .llm
            .custom_providers
            .get_mut("llm-gateway")
            .unwrap()
            .config
            .models[0];
        model.reasoning_efforts = efforts;
        if let Some(effort) = static_effort {
            model
                .request_parameters
                .insert("reasoning_effort".into(), serde_json::json!(effort));
        }
        config.worker.llm.validate_providers().unwrap();
        let provider = crate::create_llm_provider(&config).unwrap();
        assert_eq!(provider.name(), "llm-gateway");
        if static_effort.is_some() {
            let mut invalid = ChatRequest::new_user("unsupported", "model");
            invalid.reasoning_effort = Some(ReasoningEffort::High);
            assert!(provider
                .bind_request(invalid)
                .unwrap_err()
                .is_code(talos_error::ErrorCode::InvalidRequest));
        }
        provider
            .chat(ChatRequest::new_user("Off", "model"))
            .await
            .unwrap();
        let mut enabled = ChatRequest::new_user("On", "model");
        enabled.reasoning_effort = Some(ReasoningEffort::Medium);
        let bound = provider.bind_request(enabled).unwrap();
        let repeated = provider.bind_request(bound.clone()).unwrap();
        assert_eq!(bound.reasoning_effort, repeated.reasoning_effort);
        assert_eq!(bound.request_parameters, repeated.request_parameters);
        provider.chat(repeated).await.unwrap();
    }
    let requests = server.await.unwrap();
    for ((headers, body), (thinking, effort)) in requests.into_iter().zip([
        (false, None),
        (true, Some("medium")),
        (false, None),
        (true, None),
        (false, Some("light")),
        (true, Some("light")),
    ]) {
        assert!(headers.starts_with("POST /v1/chat/completions"));
        assert!(!headers.to_ascii_lowercase().contains("authorization:"));
        assert_eq!(body["model"], "model");
        assert_eq!(
            body["chat_template_kwargs"],
            serde_json::json!({"enable_thinking":thinking,"other":7})
        );
        assert_eq!(
            body.get("reasoning_effort"),
            effort.map(serde_json::Value::from).as_ref()
        );
    }
}

const NATIVE_CONNECTIONS: &[(&str, &str)] = &[
    ("openai", "responses"),
    ("anthropic", "messages"),
    ("bailian", "chat"),
    ("deepseek", "messages"),
    ("openrouter", "responses"),
    ("ollama", "chat"),
];

fn native_config(provider: &str, protocol: &str, url: &str) -> Config {
    let mut config = Config::default();
    config.worker.llm = serde_json::from_value(serde_json::json!({
        "provider":provider, "model":"model",
        (provider): {"protocol":protocol, "base_url":url, "api_key":"loopback-only-key",
            "http_timeouts":{"connect_secs":1,"response_secs":1,"stream_idle_secs":1,"stream_total_secs":3},
            "models":[{"id":"model"}]}
    })).unwrap();
    config
}

async fn serve_response(
    status: &str,
    content_type: &'static str,
    header_delay: Duration,
    chunks: Vec<(Duration, &'static str)>,
) -> (String, tokio::task::JoinHandle<(String, serde_json::Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let status = status.to_owned();
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = read_request(&mut socket).await;
        assert!(request.0.starts_with("POST "));
        tokio::time::sleep(header_delay).await;
        let headers = format!(
            "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\nconnection: close\r\n\r\n"
        );
        if socket.write_all(headers.as_bytes()).await.is_err() {
            return request;
        }
        for (delay, chunk) in chunks {
            tokio::time::sleep(delay).await;
            if socket.write_all(chunk.as_bytes()).await.is_err() {
                return request;
            }
        }
        request
    });
    (url, task)
}

#[tokio::test]
async fn native_connections_allow_progress_beyond_nonstream_deadline() {
    for &(provider, protocol) in NATIVE_CONNECTIONS {
        let terminal = match protocol {
            "responses" => concat!(
                "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"OK\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n",
            ),
            "messages" => concat!(
                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"OK\"}}\n\n",
                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                "data: {\"type\":\"message_stop\"}\n\n",
            ),
            _ => "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        };
        let (url, task) = serve_response(
            "200 OK",
            "text/event-stream",
            Duration::ZERO,
            vec![
                (Duration::from_millis(600), ": heartbeat\n\n"),
                (Duration::from_millis(600), terminal),
            ],
        )
        .await;
        let config = native_config(provider, protocol, &url);
        let provider = crate::create_llm_provider(&config).unwrap();
        let mut events = provider
            .stream_model_blocks(ChatRequest::new_user("hello", "model"))
            .await
            .unwrap();
        let mut done = false;
        let mut text = String::new();
        while let Some(event) = events.next().await {
            match event.unwrap() {
                ModelBlockStreamEvent::Done { .. } => done = true,
                ModelBlockStreamEvent::BlockDelta {
                    delta: ModelBlockDelta::AssistantText { delta },
                    ..
                } => text.push_str(&delta),
                _ => {}
            }
        }
        assert!(done);
        assert_eq!(text, "OK");
        task.await.unwrap();
    }
}

fn capture_model_http_log() -> (tempfile::NamedTempFile, tracing::subscriber::DefaultGuard) {
    let log = tempfile::NamedTempFile::new().unwrap();
    let guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .json()
            .with_writer(log.reopen().unwrap())
            .finish(),
    );
    (log, guard)
}

fn model_http_events(raw: &str) -> Vec<serde_json::Value> {
    raw.lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|record| record["target"] == "talos_llm_provider::http")
        .map(|mut record| record["fields"].take())
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn native_connections_report_request_body_and_idle_timeouts() {
    let (log, _guard) = capture_model_http_log();
    let mut expected = Vec::new();
    for &(provider_name, protocol) in NATIVE_CONNECTIONS {
        for (event, header_delay, stream) in [
            ("transport_failure", Duration::from_secs(2), false),
            ("response_body_failure", Duration::ZERO, false),
            ("stream_failure", Duration::ZERO, true),
        ] {
            let (url, task) = serve_response(
                "200 OK",
                "text/event-stream",
                header_delay,
                vec![(Duration::from_secs(2), "{}")],
            )
            .await;
            let config = native_config(provider_name, protocol, &url);
            let provider = crate::create_llm_provider(&config).unwrap();
            let request = ChatRequest::new_user("loopback-only-prompt", "model");
            let error = tokio::time::timeout(Duration::from_secs(3), async {
                if stream {
                    provider
                        .stream_model_blocks(request)
                        .await
                        .unwrap()
                        .next()
                        .await
                        .unwrap()
                        .unwrap_err()
                } else {
                    provider.chat(request).await.unwrap_err()
                }
            })
            .await
            .unwrap();
            assert_eq!(error.error_code(), talos_error::ErrorCode::Timeout);
            task.abort();
            expected.push((provider_name, protocol, event, stream));
        }
    }
    let raw = std::fs::read_to_string(log.path()).unwrap();
    let events = model_http_events(&raw);
    assert_eq!(events.len(), expected.len(), "{raw}");
    for (fields, (provider, protocol, event, stream)) in events.iter().zip(expected) {
        assert_eq!(fields["provider"], provider);
        assert_eq!(fields["model"], "model");
        assert_eq!(fields["protocol"], protocol);
        assert_eq!(fields["event"], event);
        assert_eq!(fields["stream"], stream);
        assert_eq!(fields["failure"], "timeout");
        assert_eq!(fields["will_retry"], false);
        assert_eq!(fields["connect_secs"], 1);
        assert_eq!(
            fields["response_secs"].as_u64(),
            if stream { None } else { Some(1) }
        );
        assert_eq!(
            fields["stream_idle_secs"].as_u64(),
            if stream { Some(1) } else { None }
        );
        assert_eq!(
            fields["stream_total_secs"].as_u64(),
            if stream { Some(3) } else { None }
        );
    }
    assert!(!raw.contains("127.0.0.1"));
    assert!(!raw.contains("loopback-only-key") && !raw.contains("loopback-only-prompt"));
}

#[tokio::test(flavor = "current_thread")]
async fn native_connections_log_rejections_without_replacing_typed_errors() {
    let (log, _guard) = capture_model_http_log();
    for &(provider, protocol) in NATIVE_CONNECTIONS {
        let (url, task) = serve_response("400 Bad Request", "application/json", Duration::ZERO, vec![
            (Duration::ZERO, r#"{"error":{"code":"context_length_exceeded","message":"private upstream detail"}}"#),
        ]).await;
        let config = native_config(provider, protocol, &url);
        let provider = crate::create_llm_provider(&config).unwrap();
        let error = provider
            .chat(ChatRequest::new_user("hello", "model"))
            .await
            .unwrap_err();
        assert_eq!(
            error.error_code(),
            talos_error::ErrorCode::ContextWindowExceeded
        );
        task.await.unwrap();
    }
    let raw = std::fs::read_to_string(log.path()).unwrap();
    assert!(!raw.contains("private upstream detail"));
    let events = model_http_events(&raw);
    assert_eq!(events.len(), NATIVE_CONNECTIONS.len(), "{raw}");
    for (fields, &(provider, protocol)) in events.iter().zip(NATIVE_CONNECTIONS) {
        assert_eq!(fields["event"], "http_rejection");
        assert_eq!(fields["provider"], provider);
        assert_eq!(fields["protocol"], protocol);
        assert_eq!(fields["http_status"], 400);
        assert_eq!(fields["will_retry"], false);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn alternate_protocols_route_stream_diagnostics_with_wire_identity() {
    let (log, _guard) = capture_model_http_log();
    let cases = [
        ("openrouter", "chat", "/v1/chat/completions"),
        ("openrouter", "messages", "/v1/messages"),
        ("custom-fixture", "responses", "/v1/responses"),
        ("custom-fixture", "messages", "/v1/messages"),
    ];
    for (provider_name, protocol, path) in cases {
        let (url, task) = serve_response(
            "200 OK",
            "text/event-stream",
            Duration::ZERO,
            vec![(Duration::from_secs(2), "{}")],
        )
        .await;
        let config = if provider_name == "openrouter" {
            native_config(provider_name, protocol, &url)
        } else {
            let mut config = Config::default();
            config.worker.llm = serde_json::from_value(serde_json::json!({
                "provider": provider_name, "model": "model",
                "custom_providers": {(provider_name): {"name": "Fixture", "base_url": url,
                    "protocol": protocol, "models": [{"id": "model"}],
                    "http_timeouts": {"connect_secs": 1, "response_secs": 1,
                                      "stream_idle_secs": 1, "stream_total_secs": 3}}}
            }))
            .unwrap();
            config
        };
        let provider = crate::create_llm_provider(&config).unwrap();
        let mut stream = provider
            .stream_model_blocks(ChatRequest::new_user("hello", "model"))
            .await
            .unwrap();
        let error = stream.next().await.unwrap().unwrap_err();
        assert_eq!(error.error_code(), talos_error::ErrorCode::Timeout);
        assert!(error
            .diagnostic_message()
            .contains(&format!("provider={provider_name} model=model")));
        // The request was sent through the selected wire protocol, not just labelled as such.
        let (headers, body) = task.await.unwrap();
        assert!(headers.starts_with(&format!("POST {path} ")));
        assert_eq!(body["model"], "model");
    }
    let raw = std::fs::read_to_string(log.path()).unwrap();
    let events = model_http_events(&raw);
    assert_eq!(events.len(), cases.len(), "{raw}");
    for (record, (provider, protocol, _)) in events.iter().zip(cases) {
        assert_eq!(record["event"], "stream_failure");
        assert_eq!(record["provider"], provider);
        assert_eq!(record["protocol"], protocol);
        assert_eq!(record["model"], "model");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn openai_keeps_retry_attempt_identity_when_the_accepted_stream_stalls() {
    for log_request_id in [true, false] {
        let (log, _guard) = capture_model_http_log();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        const PARTIAL: &str = "data: {";
        let server = tokio::spawn(async move {
            let retry_request = {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_request(&mut socket).await.1;
                socket.write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 2\r\nx-request-id: retry-503\r\nretry-after: 0\r\nconnection: close\r\n\r\n{}").await.unwrap();
                request
            };
            let (mut socket, _) = listener.accept().await.unwrap();
            let accepted_request = read_request(&mut socket).await.1;
            assert_eq!(retry_request, accepted_request);
            assert_eq!(accepted_request["model"], "wire-model");
            socket.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nrequest-id: accepted-200\r\nconnection: close\r\n\r\n{PARTIAL}").as_bytes()).await.unwrap();
            let _ = socket.read(&mut [0]).await;
        });
        let mut config = native_config("openai", "responses", &url);
        config.logging.upstream_request_id = log_request_id;
        let provider = crate::create_llm_provider(&config).unwrap();
        let mut stream = provider
            .stream_model_blocks(ChatRequest::new_user("hello", "wire-model"))
            .await
            .unwrap();
        assert_eq!(
            stream.next().await.unwrap().unwrap_err().error_code(),
            talos_error::ErrorCode::Timeout
        );
        assert!(stream.next().await.is_none());
        tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap();
        let raw = std::fs::read_to_string(log.path()).unwrap();
        let events = model_http_events(&raw);
        assert_eq!(events.len(), 2, "{raw}");
        for (index, (event, id, status, will_retry)) in [
            ("http_rejection", "retry-503", 503, true),
            ("stream_failure", "accepted-200", 200, false),
        ]
        .into_iter()
        .enumerate()
        {
            let fields = &events[index];
            assert_eq!(fields["provider"], "openai");
            assert_eq!(fields["model"], "wire-model");
            assert_eq!(fields["protocol"], "responses");
            assert_eq!(fields["attempt"], index + 1);
            assert_eq!(fields["max_attempts"], 6);
            assert_eq!(fields["event"], event);
            if log_request_id {
                assert_eq!(fields["upstream_request_id"], id);
            } else {
                assert!(fields["upstream_request_id"].is_null(), "{fields}");
                assert!(!raw.contains(id), "{raw}");
            }
            assert_eq!(fields["http_status"], status);
            assert_eq!(fields["will_retry"], will_retry);
        }
        assert_eq!(events[1]["received_bytes"], PARTIAL.len());
    }
}

#[tokio::test]
async fn native_maximum_selections_survive_configuration_and_request_binding() {
    use talos_types::{ModelRef, ModelSelection};
    for (provider_id, protocol, model_id, effort, expected) in [
        (
            "anthropic",
            "messages",
            "claude-opus-5-5",
            ReasoningEffort::Max,
            "max",
        ),
        (
            "anthropic",
            "messages",
            "claude-opus-5",
            ReasoningEffort::XHigh,
            "xhigh",
        ),
        (
            "bailian",
            "chat",
            "qwen4-max",
            ReasoningEffort::High,
            "high",
        ),
        (
            "bailian",
            "chat",
            "qwen4-max",
            ReasoningEffort::XHigh,
            "xhigh",
        ),
        (
            "deepseek",
            "chat",
            "deepseek-flash",
            ReasoningEffort::Max,
            "max",
        ),
        (
            "openrouter",
            "chat",
            "openai/gpt-6.2-sol",
            ReasoningEffort::Max,
            "max",
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_request(&mut socket).await;
            let body = if protocol == "messages" {
                serde_json::json!({"id":"msg","type":"message","role":"assistant","model":model_id,"content":[{"type":"text","text":"OK"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}})
            } else {
                serde_json::json!({"model":model_id,"choices":[{"message":{"role":"assistant","content":"OK"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}})
            }.to_string();
            let response = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            socket.write_all(response.as_bytes()).await.unwrap();
            request
        });
        let mut config = native_config(provider_id, protocol, &url);
        config.worker.llm.model = model_id.to_owned();
        let selected = match provider_id {
            "anthropic" => &mut config.worker.llm.anthropic,
            "bailian" => &mut config.worker.llm.bailian,
            "deepseek" => &mut config.worker.llm.deepseek,
            "openrouter" => &mut config.worker.llm.openrouter,
            _ => unreachable!(),
        };
        let model = &mut selected.models[0];
        model.id = model_id.to_owned();
        model.reasoning = true;
        model.reasoning_efforts = Some(vec![ReasoningEffort::Medium, effort]);
        if provider_id == "anthropic" {
            model.request_parameters =
                serde_json::from_value(serde_json::json!({"thinking":{"type":"adaptive"}}))
                    .unwrap();
        }
        let selection = ModelSelection::new(
            ModelRef {
                provider: provider_id.to_owned(),
                id: model_id.to_owned(),
            },
            Some(effort),
        );
        let restored: ModelSelection =
            serde_json::from_value(serde_json::to_value(&selection).unwrap()).unwrap();
        let provider = crate::create_llm_provider(&config).unwrap();
        let mut request = ChatRequest::new_user("selected effort", model_id);
        request.reasoning_effort = restored.reasoning_effort;
        let bound = provider.bind_request(request).unwrap();
        let repeated = provider.bind_request(bound).unwrap();
        assert_eq!(repeated.reasoning_effort, Some(effort));
        provider.chat(repeated).await.unwrap();
        let (headers, body) = server.await.unwrap();
        if protocol == "messages" {
            assert!(headers.starts_with("POST /v1/messages"));
            assert_eq!(body["thinking"], serde_json::json!({"type":"adaptive"}));
            assert_eq!(
                body["output_config"],
                serde_json::json!({"effort":expected})
            );
        } else if provider_id == "openrouter" {
            assert_eq!(body["reasoning"]["effort"], expected);
        } else {
            assert_eq!(body["reasoning_effort"], expected);
        }
        assert!(body.get("thinking_budget").is_none());
    }
}

#[tokio::test]
async fn missing_model_configuration_rejects_model_block_requests() {
    let mut config = Config::default();
    config.worker.llm.provider = "openai".into();
    config.worker.llm.model = "missing-model".into();
    config.worker.llm.openai.api_key = None;
    let provider = crate::create_llm_provider(&config).unwrap();
    let error = match provider
        .stream_model_blocks(ChatRequest::new_user("hello", "missing-model"))
        .await
    {
        Ok(_) => panic!("Unconfigured provider must reject execution"),
        Err(error) => error,
    };
    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn native_provider_defaults_preserve_identity_and_protocol() {
    let chat = r#"{"model":"model","choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#;
    let responses = r#"{"id":"resp_1","model":"model","status":"completed","output_text":"ok","output":[],"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}"#;
    for (name, path, body) in [
        ("openrouter", "/v1/chat/completions", chat),
        ("openai", "/v1/responses", responses),
        ("deepseek", "/v1/chat/completions", chat),
    ] {
        let (url, server) = serve_response(
            "200 OK",
            "application/json",
            Duration::ZERO,
            vec![(Duration::ZERO, body)],
        )
        .await;
        let mut config = Config::default();
        config.worker.llm = serde_json::from_value(serde_json::json!({
            "provider":name, "model":"model",
            (name): {"api_key":"loopback-only-key", "base_url":url, "models":[{"id":"model"}]}
        }))
        .unwrap();
        let provider = crate::create_llm_provider(&config).unwrap();
        assert_eq!(provider.name(), name);
        assert_eq!(provider.default_model(), "model");
        let response = provider
            .chat(ChatRequest::new_user("hello", "model"))
            .await
            .unwrap();
        assert_eq!(response.content, "ok");
        let (headers, _) = server.await.unwrap();
        assert!(headers.starts_with(&format!("POST {path} ")));
    }
}

#[test]
fn provider_tls_policy_is_verified_without_a_proxy() {
    if std::env::var_os("TALOS_TEST_TLS_CHILD").is_some() {
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(exercise_provider_https_verification());
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "configured_provider::tests::provider_tls_policy_is_verified_without_a_proxy",
            "--nocapture",
        ])
        .env("TALOS_TEST_TLS_CHILD", "1")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .env_remove("all_proxy")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

async fn exercise_provider_https_verification() {
    use std::sync::Arc;
    use tokio_rustls::TlsAcceptor;

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let certificate = rcgen::generate_simple_self_signed(vec!["other.invalid".into()]).unwrap();
    let tls = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![certificate.cert.der().clone()],
            certificate.signing_key.into(),
        )
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(tls));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut accepted = 0;
        for _ in 0..21 {
            let (socket, _) = listener.accept().await.unwrap();
            if let Ok(mut stream) = acceptor.accept(socket).await {
                let mut request = [0; 4096];
                assert_ne!(stream.read(&mut request).await.unwrap(), 0);
                accepted += 1;
                stream
                    .write_all(
                        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await
                    .unwrap();
            }
        }
        accepted
    });
    for provider in [
        "anthropic",
        "openai",
        "bailian",
        "deepseek",
        "ollama",
        "openrouter",
        "local",
    ] {
        for skip in [None, Some(false), Some(true)] {
            let mut connection =
                serde_json::json!({"base_url":url,"api_key":"fixture", "models":[{"id":"model"}]});
            if let Some(skip) = skip {
                connection["tls_insecure_skip_verify"] = skip.into();
            }
            let mut llm = serde_json::json!({"provider":provider,"model":"model"});
            if provider == "local" {
                let mut custom = connection;
                custom["name"] = "Local".into();
                custom["protocol"] = "chat".into();
                llm["custom_providers"] = serde_json::json!({"local":custom});
            } else {
                llm[provider] = connection;
            }
            let mut config = Config::default();
            config.worker.llm = serde_json::from_value(llm).unwrap();
            let provider_name = provider;
            let provider = crate::create_llm_provider(&config).unwrap();
            let error = tokio::time::timeout(
                Duration::from_secs(10),
                provider.chat(ChatRequest::new_user("hello", "model")),
            )
            .await
            .unwrap()
            .unwrap_err();
            assert_eq!(
                error.error_code(),
                if skip == Some(true) {
                    talos_error::ErrorCode::ProviderUnavailable
                } else {
                    talos_error::ErrorCode::InternalError
                },
                "provider={provider_name} skip={skip:?}",
            );
        }
    }
    assert_eq!(server.await.unwrap(), 7);
}
