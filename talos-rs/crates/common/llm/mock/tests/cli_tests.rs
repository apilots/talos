use futures_util::StreamExt;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

fn mockllm_bin() -> String {
    std::env::var("CARGO_BIN_EXE_mockllm")
        .unwrap_or_else(|_| env!("CARGO_BIN_EXE_mockllm").to_owned())
}

/// Ensures spawned `mockllm` processes are always killed and reaped on panic or timeout.
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn inner_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("child still owned")
    }

    fn wait_bounded(mut self, timeout: Duration) -> ExitStatus {
        let mut child = self.0.take().expect("child still owned");
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = child.try_wait().expect("try_wait should work") {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("mockllm did not exit within {timeout:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_stdio_immediate_eof_exits_promptly_and_bind_accepts_ip_only() {
    // Immediate EOF (`</dev/null`) must print URL and exit 0 without hanging.
    let mut guard = ChildGuard::new(
        Command::new(mockllm_bin())
            .args(["--stdio", "--bind", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("mockllm --stdio should spawn"),
    );
    let mut stdout = BufReader::new(guard.inner_mut().stdout.take().unwrap());
    let mut url = String::new();
    stdout.read_line(&mut url).unwrap();
    assert!(url.trim().starts_with("http://127.0.0.1:"), "{url}");
    let status = guard.wait_bounded(Duration::from_secs(5));
    assert!(status.success(), "immediate EOF should exit 0");

    // Non-IP hostname for --bind must be rejected (IP-only, no DNS).
    let bad = ChildGuard::new(
        Command::new(mockllm_bin())
            .args(["--stdio", "--bind", "localhost"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("mockllm should spawn"),
    );
    let bad_status = bad.wait_bounded(Duration::from_secs(5));
    assert!(!bad_status.success(), "--bind localhost must fail");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_script_unused_step_fails_on_immediate_eof() {
    let dir = std::env::temp_dir().join(format!("talos-mockllm-unused-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script_path = dir.join("script.json");
    let script = json!({
        "steps": [{ "expect": { "model": "SENTINEL_MODEL" }, "response": { "text": "ok" } }]
    });
    std::fs::write(&script_path, serde_json::to_vec(&script).unwrap()).unwrap();

    let mut guard = ChildGuard::new(
        Command::new(mockllm_bin())
            .arg(&script_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("mockllm should spawn"),
    );
    let mut stdout = BufReader::new(guard.inner_mut().stdout.take().unwrap());
    let mut stderr = guard.inner_mut().stderr.take().unwrap();
    let mut url = String::new();
    stdout.read_line(&mut url).unwrap();
    assert!(url.trim().starts_with("http://127.0.0.1:"), "{url}");

    let status = guard.wait_bounded(Duration::from_secs(5));
    assert!(!status.success(), "unused script step must exit non-zero");
    let mut err_text = String::new();
    stderr.read_to_string(&mut err_text).unwrap();
    assert!(err_text.contains("1 unused required step"), "{err_text}");
    assert!(!err_text.contains("SENTINEL_MODEL"), "{err_text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_script_mode_runs_tool_loop_and_verifies_on_stdin_eof() {
    let dir = std::env::temp_dir().join(format!("talos-mockllm-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script_path = dir.join("script.json");
    let script = json!({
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
    });
    std::fs::write(&script_path, serde_json::to_vec_pretty(&script).unwrap()).unwrap();

    let mut guard = ChildGuard::new(
        Command::new(mockllm_bin())
            .arg(&script_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("mockllm binary should spawn"),
    );

    let mut stdout = BufReader::new(guard.inner_mut().stdout.take().unwrap());
    let mut url = String::new();
    stdout.read_line(&mut url).unwrap();
    let url = url.trim().to_owned();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");

    let client = reqwest::Client::new();
    let endpoint = format!("{url}/v1/chat/completions");
    let r1: Value = client
        .post(&endpoint)
        .json(&json!({
            "model": "gpt-test",
            "stream": false,
            "messages": [{ "role": "user", "content": "run echo" }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r1["choices"][0]["message"]["tool_calls"][0]["id"], "call_1");

    let r2: Value = client
        .post(&endpoint)
        .json(&json!({
            "model": "gpt-test",
            "stream": false,
            "messages": [
                { "role": "user", "content": "run echo" },
                {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": { "name": "Bash", "arguments": "{\"command\":\"echo hi\"}" }
                    }]
                },
                { "role": "tool", "tool_call_id": "call_1", "name": "Bash", "content": "hi" }
            ]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r2["choices"][0]["message"]["content"], "completed: hi");

    drop(guard.inner_mut().stdin.take());
    let status = guard.wait_bounded(Duration::from_secs(5));
    assert!(status.success(), "mockllm should exit 0 after valid script");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_stdio_mode_handles_concurrent_streams_headers_and_malformed_json() {
    let mut guard = ChildGuard::new(
        Command::new(mockllm_bin())
            .arg("--stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("mockllm --stdio should spawn"),
    );

    let mut stdin = guard.inner_mut().stdin.take().unwrap();
    let mut stdout = BufReader::new(guard.inner_mut().stdout.take().unwrap());
    let mut url = String::new();
    stdout.read_line(&mut url).unwrap();
    let url = url.trim().to_owned();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");

    let client = reqwest::Client::new();
    // Malformed JSON request returns controlled 400 without leaking raw body or crashing on EOF.
    let malformed = client
        .post(format!("{url}/v1/chat/completions"))
        .body("bad-SENTINEL_MALFORMED")
        .send()
        .await
        .unwrap();
    assert_eq!(malformed.status().as_u16(), 400);
    let malformed_body = malformed.text().await.unwrap();
    assert!(
        !malformed_body.contains("SENTINEL_MALFORMED"),
        "{malformed_body}"
    );

    // 1. Start a held SSE stream on /custom/v1/messages and keep it open.
    let held_url = format!("{url}/custom/v1/messages");
    let (chunk_tx, chunk_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let held_task = tokio::spawn(async move {
        let resp = reqwest::Client::new()
            .post(&held_url)
            .header("X-Api-Key", "dummy-key")
            .json(&json!({ "model": "claude-test", "stream": true, "messages": [] }))
            .send()
            .await
            .unwrap();
        let mut stream = resp.bytes_stream();
        let first = stream.next().await.unwrap().unwrap();
        let _ = chunk_tx.send(first);
        let _ = release_rx.await;
        drop(stream);
    });

    let mut req1_line = String::new();
    stdout.read_line(&mut req1_line).unwrap();
    let req1: Value = serde_json::from_str(&req1_line).unwrap();
    assert_eq!(req1["path"], "/custom/v1/messages");
    assert_eq!(req1["headers"]["x-api-key"], "dummy-key");
    assert_eq!(req1["body"]["model"], "claude-test");
    writeln!(stdin, r#"{{"text":"held","wait_for_disconnect":true}}"#).unwrap();
    stdin.flush().unwrap();

    let first_bytes = tokio::time::timeout(Duration::from_secs(5), chunk_rx)
        .await
        .expect("held stream should emit first chunk")
        .unwrap();
    assert!(String::from_utf8_lossy(&first_bytes).contains("event: message_start"));

    // 2. While stream #1 is still held open, request #2 on /v1/responses returns 502 + custom header.
    let second_url = format!("{url}/v1/responses");
    let second_task = tokio::spawn(async move {
        client
            .post(&second_url)
            .json(&json!({ "model": "gpt-test", "stream": false, "input": [] }))
            .send()
            .await
            .unwrap()
    });

    let mut req2_line = String::new();
    stdout.read_line(&mut req2_line).unwrap();
    let req2: Value = serde_json::from_str(&req2_line).unwrap();
    assert_eq!(req2["path"], "/v1/responses");
    writeln!(
        stdin,
        r#"{{"status":502,"json":{{"error":{{"message":"bad gateway"}}}},"headers":{{"x-request-id":"fixture-http-502"}}}}"#
    )
    .unwrap();
    stdin.flush().unwrap();

    let resp2 = tokio::time::timeout(Duration::from_secs(5), second_task)
        .await
        .expect("second request should not be blocked by held stream")
        .unwrap();
    assert_eq!(resp2.status().as_u16(), 502);
    assert_eq!(resp2.headers()["x-request-id"], "fixture-http-502");

    // 3. Release held stream and close stdin -> clean exit 0 even after earlier malformed JSON.
    let _ = release_tx.send(());
    held_task.await.unwrap();
    drop(stdin);
    let status = guard.wait_bounded(Duration::from_secs(5));
    assert!(status.success(), "mockllm --stdio should exit 0 on EOF");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_stdio_flushes_delayed_final_reply_before_eof_exit_and_rejects_bad_script_status() {
    // 1. Final --stdio reply with delay_ms followed immediately by stdin EOF still flushes completely.
    let mut guard = ChildGuard::new(
        Command::new(mockllm_bin())
            .arg("--stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("mockllm --stdio should spawn"),
    );
    let mut stdin = guard.inner_mut().stdin.take().unwrap();
    let mut stdout = BufReader::new(guard.inner_mut().stdout.take().unwrap());
    let mut url = String::new();
    stdout.read_line(&mut url).unwrap();
    let endpoint = format!("{}/v1/chat/completions", url.trim());

    let req_task = tokio::spawn(async move {
        reqwest::Client::new()
            .post(&endpoint)
            .json(&json!({ "model": "gpt-test", "stream": false, "messages": [] }))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    });

    let mut req_line = String::new();
    stdout.read_line(&mut req_line).unwrap();
    writeln!(stdin, r#"{{"text":"test","delay_ms":20}}"#).unwrap();
    stdin.flush().unwrap();
    drop(stdin);

    let body = tokio::time::timeout(Duration::from_secs(5), req_task)
        .await
        .expect("delayed final reply should flush before shutdown")
        .unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "test");
    let status = guard.wait_bounded(Duration::from_secs(5));
    assert!(status.success(), "mockllm --stdio should exit 0");

    // 2. Static script with invalid status 999 fails instead of exiting 0.
    let dir = std::env::temp_dir().join(format!("talos-mockllm-badstatus-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script_path = dir.join("bad.json");
    std::fs::write(
        &script_path,
        serde_json::to_vec(&json!({ "steps": [{ "response": { "status": 999, "text": "x" } }] }))
            .unwrap(),
    )
    .unwrap();
    let bad = ChildGuard::new(
        Command::new(mockllm_bin())
            .arg(&script_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("mockllm should spawn"),
    );
    assert!(!bad.wait_bounded(Duration::from_secs(5)).success());
    let _ = std::fs::remove_dir_all(&dir);
}
