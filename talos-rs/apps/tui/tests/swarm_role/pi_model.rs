use serde_json::{json, Value};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

pub(super) async fn complete_after(
    listener: TcpListener,
    revoke: impl std::future::Future<Output = ()>,
) {
    let mut stream = request(&listener, None).await;
    revoke.await;
    respond(
        &mut stream,
        json!({"role": "assistant", "content": "untrusted result"}),
        "stop",
    )
    .await;
}

// Only the model is scripted. Pi must execute both tools and feed their results
// back through the OpenAI chat completions protocol before it can receive "done".
pub(super) async fn start() -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let post = json!({
            "clientRequestId": "pi-post",
            "expectedRevision": {"objectiveRevision": 1, "planRevision": 1},
            "body": "ACP evidence"
        });
        let command = format!("echo '{post}' | talos swarm board post");
        let mut previous = None;
        for (id, command) in [
            ("call_post", command.as_str()),
            ("call_read", "talos swarm board read"),
        ] {
            let mut stream = request(&listener, previous).await;
            let delta = json!({"role": "assistant", "tool_calls": [{
                "index": 0, "id": id, "type": "function",
                "function": {"name": "bash", "arguments": json!({"command": command}).to_string()}
            }]});
            respond(&mut stream, delta, "tool_calls").await;
            previous = Some(id);
        }
        let mut stream = request(&listener, previous).await;
        respond(
            &mut stream,
            json!({"role": "assistant", "content": "done"}),
            "stop",
        )
        .await;
    });
    (port, task)
}

async fn request(listener: &TcpListener, previous: Option<&str>) -> TcpStream {
    let (stream, _) = listener.accept().await.unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert!(line.starts_with("POST /v1/chat/completions "));
    let mut length = None;
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some((_, value)) = line
            .split_once(':')
            .filter(|(key, _)| key.eq_ignore_ascii_case("content-length"))
        {
            length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let length = length.unwrap();
    assert!(length <= 1024 * 1024);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.unwrap();
    let request: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(request["model"], "mock");
    if let Some(id) = previous {
        let tool = request["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(tool["role"], "tool");
        assert_eq!(tool["tool_call_id"], id);
        let receipt: Value = serde_json::from_str(tool["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            receipt,
            json!({
                "posts": [{"seq": 1, "sender": "coordinator", "body": "ACP evidence"}],
                "latestSeq": 1, "hasMore": false
            })
        );
    }
    reader.into_inner()
}

async fn respond(stream: &mut TcpStream, delta: Value, finish: &str) {
    let chunk = |delta: Value, reason: Option<&str>| {
        json!({
            "id": "chat", "object": "chat.completion.chunk", "model": "mock",
            "choices": [{"index": 0, "delta": delta, "finish_reason": reason}]
        })
    };
    let start = chunk(delta, None);
    let end = chunk(json!({}), Some(finish));
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
         data: {start}\n\ndata: {end}\n\ndata: [DONE]\n\n"
    );
    stream.write_all(response.as_bytes()).await.unwrap();
}
