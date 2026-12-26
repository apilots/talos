//! Thin executable starting [`talos_llm_mock::MockHttpServer`] in `--stdio` or static script mode.

use serde_json::json;
use std::io::{BufRead, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::ExitCode;
use std::sync::Arc;
use talos_llm_mock::{MockHttpServer, MockResponse, MockScript, ScriptResponse};
use tokio::sync::{mpsc, oneshot, Mutex};

const USAGE: &str =
    "Usage: mockllm --stdio [PORT] [--bind <ip>] | mockllm [--script] <script.json>";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("-h" | "--help") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("--stdio") => run_stdio(&args[1..]).await,
        Some("--script") if args.len() == 2 => run_script(&args[1]).await,
        Some(path) if args.len() == 1 && !path.starts_with('-') => run_script(path).await,
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn parse_stdio_bind(rest: &[String]) -> Result<SocketAddr, String> {
    let mut ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let mut port: Option<u16> = None;
    let mut idx = 0;
    while idx < rest.len() {
        if rest[idx] == "--bind" {
            let raw_ip = rest
                .get(idx + 1)
                .ok_or_else(|| "missing IP value for --bind".to_owned())?;
            ip = raw_ip
                .parse::<IpAddr>()
                .map_err(|_| "invalid IP address for --bind".to_owned())?;
            idx += 2;
        } else if port.is_none() && !rest[idx].starts_with('-') {
            port = Some(
                rest[idx]
                    .parse::<u16>()
                    .map_err(|_| "invalid port for --stdio".to_owned())?,
            );
            idx += 1;
        } else {
            return Err("unexpected arguments for --stdio".to_owned());
        }
    }
    Ok(SocketAddr::new(ip, port.unwrap_or(0)))
}

fn spawn_stdin_reader() -> (mpsc::UnboundedReceiver<String>, oneshot::Receiver<()>) {
    let (line_tx, line_rx) = mpsc::unbounded_channel::<String>();
    let (eof_tx, eof_rx) = oneshot::channel::<()>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut line = String::new();
        let mut locked = stdin.lock();
        loop {
            line.clear();
            match locked.read_line(&mut line) {
                Ok(0) | Err(_) => {
                    let _ = eof_tx.send(());
                    break;
                }
                Ok(_) => {
                    if line_tx
                        .send(line.trim_end_matches(['\r', '\n']).to_owned())
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    });
    (line_rx, eof_rx)
}

async fn run_stdio(rest: &[String]) -> ExitCode {
    let bind_addr = match parse_stdio_bind(rest) {
        Ok(addr) => addr,
        Err(err) => {
            eprintln!("mockllm: {err}");
            return ExitCode::from(2);
        }
    };

    let (line_rx, eof_rx) = spawn_stdin_reader();
    let pipe = Arc::new(Mutex::new(line_rx));
    let initial_lock = pipe.lock().await;
    let handler_pipe = pipe.clone();

    let server = match MockHttpServer::start_on_with_async_handler(
        bind_addr,
        move |path, headers, body| {
            let pipe = handler_pipe.clone();
            async move {
                let reply_line = {
                    let mut rx = pipe.lock().await;
                    let req_line = json!({
                        "path": path,
                        "headers": headers,
                        "body": body,
                    })
                    .to_string();
                    if !write_stdout_line(&req_line) {
                        return None;
                    }
                    rx.recv().await
                };
                let line = reply_line?;
                match serde_json::from_str::<ScriptResponse>(&line) {
                    Ok(reply) => Some(reply.to_mock_response(&path, &body)),
                    Err(_) => {
                        eprintln!("mockllm: invalid stdio reply JSON");
                        Some(MockResponse::status(
                            "400 Bad Request",
                            "application/json",
                            json!({"error": {"message": "invalid stdio reply JSON", "type": "mock_reply_error"}})
                                .to_string(),
                        ))
                    }
                }
            }
        },
    )
    .await
    {
        Ok(server) => server,
        Err(err) => {
            eprintln!("mockllm: failed to bind {bind_addr}: {err}");
            return ExitCode::from(1);
        }
    };

    write_stdout_line(&server.url());
    drop(initial_lock);

    wait_eof_or_signal(eof_rx).await;
    let _ = server.shutdown().await;
    ExitCode::SUCCESS
}

async fn run_script(script_path: &str) -> ExitCode {
    let raw = match std::fs::read_to_string(script_path) {
        Ok(content) => content,
        Err(_) => {
            eprintln!("mockllm: failed to read script file");
            return ExitCode::from(2);
        }
    };
    let script: MockScript = match serde_json::from_str(&raw) {
        Ok(script) => script,
        Err(_) => {
            eprintln!("mockllm: invalid script JSON");
            return ExitCode::from(2);
        }
    };
    let server = match MockHttpServer::start_script(script).await {
        Ok(server) => server,
        Err(err) => {
            eprintln!("mockllm: failed to start server: {err}");
            return ExitCode::from(1);
        }
    };

    let (_line_rx, eof_rx) = spawn_stdin_reader();
    write_stdout_line(&server.url());

    wait_eof_or_signal(eof_rx).await;
    match server.shutdown().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("mockllm verification failed: {err}");
            ExitCode::from(1)
        }
    }
}

fn write_stdout_line(line: &str) -> bool {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{line}").is_ok() && stdout.flush().is_ok()
}

async fn wait_eof_or_signal(eof_rx: oneshot::Receiver<()>) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).expect("SIGTERM handler should install");
        tokio::select! {
            _ = eof_rx => {}
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        tokio::select! {
            _ = eof_rx => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
}
