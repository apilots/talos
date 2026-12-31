//! S3 behavioral conformance adapter for the Rust `talos-sdk` remote HTTP client.
//!
//! Invokes only public `talos_sdk` APIs (`AppServerClient::connect_computer_http`,
//! `GatewayClient`, and `AppServerClient` capability/preview methods) against
//! `TALOS_S3_ORIGIN`. Never uses hand-written HTTP, mocks, or unsupported-to-success
//! conversions.

#[path = "s3_conformance_adapter/positive.rs"]
mod positive;

use std::collections::HashSet;
use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use talos_sdk::{
    AppServerClient, AuthLogoutRequest, ErrorCode, EventUnsubscribeRequest, FilePreviewByteRange,
    FilePreviewCloseRequest, FilePreviewPrepareRequest, FilePreviewReadRequest, FilePreviewSource,
    GatewayClient, RecoverTimelineRequest, SessionActiveTurnRequest, SessionHistoryRequest,
    StartTurnRequest, SubscribeTimelineRequest, TalosError,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AdapterInput {
    target_computer: String,
    #[allow(dead_code)]
    alternate_computer: Option<String>,
    session_id: String,
    bearer_token: String,
    #[serde(default)]
    case_payloads: serde_json::Map<String, Value>,
}

impl AdapterInput {
    fn request<T: serde::de::DeserializeOwned>(&self, key: &str) -> talos_sdk::TalosResult<T> {
        self.case_payloads
            .get(key)
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    format!("Missing or malformed fixture for {key}"),
                )
            })
    }
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct AdapterOutput {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    late_reply_discarded: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    received_event_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reconciled_turn_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    admitted_turn_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    turn_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    directory_node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    write_uncertain: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    preview_closed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    preview_range_bytes: Option<usize>,
}

impl AdapterOutput {
    fn ok() -> Self {
        Self {
            status: "ok",
            ..Self::default()
        }
    }

    fn error(code: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            status: "error",
            error_code: Some(code.into()),
            reason: Some(reason.into()),
            ..Self::default()
        }
    }
}

fn summarize_error(step: &str, err: &TalosError, secret: &str) -> String {
    let api = err.to_api_error();
    let msg = api.message.replace(secret, "[REDACTED]");
    format!("{step}: code={:?}, message={msg}", api.code)
}

fn record_event_id(seen: &mut HashSet<String>, received_ids: &mut Vec<String>, id: String) {
    if seen.insert(id.clone()) {
        received_ids.push(id);
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let output = run().await;
    match serde_json::to_string(&output) {
        Ok(json) => println!("{json}"),
        Err(_) => {
            println!(r#"{{"status":"error","errorCode":"encode_failed"}}"#);
            std::process::exit(1);
        }
    }
}

async fn run() -> AdapterOutput {
    let Ok(origin) = std::env::var("TALOS_S3_ORIGIN") else {
        return AdapterOutput::error("missing_env", "Missing TALOS_S3_ORIGIN");
    };
    let Ok(scenario) = std::env::var("TALOS_S3_SCENARIO") else {
        return AdapterOutput::error("missing_env", "Missing TALOS_S3_SCENARIO");
    };
    let Ok(raw_input) = std::env::var("TALOS_S3_INPUT") else {
        return AdapterOutput::error("missing_env", "Missing TALOS_S3_INPUT");
    };
    let timeout_ms: u64 = std::env::var("TALOS_S3_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5000);
    let input: AdapterInput = match serde_json::from_str(&raw_input) {
        Ok(parsed) => parsed,
        Err(_) => {
            return AdapterOutput::error(
                "invalid_adapter_env",
                "Failed to parse TALOS_S3_INPUT JSON",
            );
        }
    };

    match scenario.as_str() {
        "positive-operations" => positive::run(&origin, &input).await,
        "account-directory" => {
            let mut client = match connect_scoped(&origin, &input) {
                Ok(client) => client,
                Err(output) => return *output,
            };
            match account_directory(&origin, &mut client, &input).await {
                Ok(node_id) => AdapterOutput {
                    directory_node_id: Some(node_id),
                    ..AdapterOutput::ok()
                },
                Err(err) => AdapterOutput::error(
                    "directory_failed",
                    summarize_error("account-directory", &err, &input.bearer_token),
                ),
            }
        }
        "target-isolation-and-logout" => {
            run_target_isolation_and_logout(&origin, &input, timeout_ms).await
        }
        "history-and-timeline-resume" => {
            run_history_and_timeline_resume(&origin, &input, timeout_ms).await
        }
        "write-uncertain-reconcile" | "project-turn-admission" => {
            run_project_turn(&origin, &input, &scenario).await
        }
        "retry-admission" => {
            let mut client = match connect_scoped(&origin, &input) {
                Ok(client) => client,
                Err(output) => return *output,
            };
            let Ok(request) = input.request("retry-user-message") else {
                return AdapterOutput::error("invalid_adapter_env", "Missing retry fixture");
            };
            match client.retry_turn(request).await {
                Ok(ack)
                    if ack.session_id == input.session_id
                        && ack.status == talos_sdk::TurnCommandStatus::Accepted =>
                {
                    AdapterOutput {
                        admitted_turn_id: Some(ack.turn_id),
                        ..AdapterOutput::ok()
                    }
                }
                _ => AdapterOutput::error("invalid_admission", "Expected an accepted retry"),
            }
        }
        "preview-cancel-and-range" => {
            run_preview_cancel_and_range(&origin, &input, timeout_ms).await
        }
        "supported-relay-discovery" => discover_relay(&origin, &input).await,
        other => AdapterOutput::error("unknown_scenario", format!("Unknown S3 scenario: {other}")),
    }
}

fn connect_scoped(
    origin: &str,
    input: &AdapterInput,
) -> Result<AppServerClient, Box<AdapterOutput>> {
    AppServerClient::connect_computer_http(
        origin,
        input.bearer_token.clone(),
        input.target_computer.clone(),
        None,
    )
    .map_err(|err| {
        Box::new(AdapterOutput::error(
            "connect_failed",
            summarize_error("connect_computer_http", &err, &input.bearer_token),
        ))
    })
}

async fn account_directory(
    origin: &str,
    client: &mut AppServerClient,
    input: &AdapterInput,
) -> talos_sdk::TalosResult<String> {
    let login = talos_sdk::GatewayLoginClient::connect(origin, None)?;
    login
        .start_cloud_login(input.request("auth/login/start")?)
        .await?;
    login
        .cloud_login_status(input.request("auth/login/status")?)
        .await?;
    login
        .cancel_cloud_login(input.request("auth/login/cancel")?)
        .await?;
    client.current_user(input.request("user/current")?).await?;
    client.local_computer().await?;
    client
        .list_computers(input.request("computer/list")?)
        .await?;
    client
        .create_computer(input.request("computer/create")?)
        .await?;
    let computer = client
        .read_computer(input.request("computer/read")?)
        .await?;
    client
        .rename_computer(input.request("computer/rename")?)
        .await?;
    client
        .set_computer_status(input.request("computer/setStatus")?)
        .await?;
    client
        .rotate_computer_credential(input.request("computer/rotateCredential")?)
        .await?;
    client
        .delete_computer(input.request("computer/delete")?)
        .await?;
    Ok(computer.node_id)
}

async fn run_target_isolation_and_logout(
    origin: &str,
    input: &AdapterInput,
    timeout_ms: u64,
) -> AdapterOutput {
    let mut client = match connect_scoped(origin, input) {
        Ok(client) => client,
        Err(output) => return *output,
    };

    if let Err(err) = client
        .get_session_history(SessionHistoryRequest {
            passive: false,
            sort: None,
            session_id: input.session_id.clone(),
            cursor: None,
            limit: None,
        })
        .await
    {
        let _ = client.shutdown().await;
        return AdapterOutput::error(
            "history_failed",
            summarize_error("get_session_history", &err, &input.bearer_token),
        );
    }

    let mut sub = match client
        .open_timeline_stream(SubscribeTimelineRequest {
            session_id: input.session_id.clone(),
            turn_id: None,
            since_event_id: None,
            replay_limit: None,
            close_when_idle: Some(false),
            close_on_terminal: None,
        })
        .await
    {
        Ok(sub) => sub,
        Err(err) => {
            let _ = client.shutdown().await;
            return AdapterOutput::error(
                "sse_open_failed",
                summarize_error("open_timeline_stream", &err, &input.bearer_token),
            );
        }
    };

    let recv_timeout = Duration::from_millis((timeout_ms / 4).clamp(150, 1000));
    if let Err(err) = match tokio::time::timeout(recv_timeout, sub.stream.recv()).await {
        Ok(res) => res.map(|_| ()),
        Err(_) => Err(TalosError::internal(
            "timed out waiting for initial SSE event",
        )),
    } {
        let _ = client.shutdown().await;
        return AdapterOutput::error(
            "sse_recv_failed",
            summarize_error("open_timeline_stream.recv", &err, &input.bearer_token),
        );
    }

    match client.auth_logout(AuthLogoutRequest {}).await {
        Ok(response) if response.success => {}
        Ok(_) => return AdapterOutput::error("logout_failed", "Logout was not acknowledged"),
        Err(err) => {
            return AdapterOutput::error(
                "logout_failed",
                summarize_error("auth_logout", &err, &input.bearer_token),
            )
        }
    }
    // The fixture attempts its late event before acknowledging logout. Keep the
    // receiver alive until then so queued events remain observable.
    let closed = matches!(
        tokio::time::timeout(recv_timeout, sub.stream.recv_with_termination()).await,
        Ok(Err(_))
    );
    AdapterOutput {
        late_reply_discarded: Some(closed),
        ..AdapterOutput::ok()
    }
}

async fn run_history_and_timeline_resume(
    origin: &str,
    input: &AdapterInput,
    timeout_ms: u64,
) -> AdapterOutput {
    let mut client = match connect_scoped(origin, input) {
        Ok(client) => client,
        Err(output) => return *output,
    };

    let history_cursor = match client
        .get_session_history(SessionHistoryRequest {
            passive: false,
            sort: None,
            session_id: input.session_id.clone(),
            cursor: None,
            limit: None,
        })
        .await
    {
        Ok(resp) => resp.last_stable_event_id,
        Err(err) => {
            let _ = client.shutdown().await;
            return AdapterOutput::error(
                "history_failed",
                summarize_error("get_session_history", &err, &input.bearer_token),
            );
        }
    };

    let mut seen = HashSet::new();
    let mut received_ids = Vec::new();
    let step_timeout = Duration::from_millis((timeout_ms / 4).clamp(200, 1200));

    let mut initial_sub = match client
        .open_timeline_stream(SubscribeTimelineRequest {
            session_id: input.session_id.clone(),
            turn_id: None,
            since_event_id: history_cursor,
            replay_limit: None,
            close_when_idle: Some(false),
            close_on_terminal: None,
        })
        .await
    {
        Ok(sub) => sub,
        Err(err) => {
            let _ = client.shutdown().await;
            return AdapterOutput::error(
                "sse_open_failed",
                summarize_error("open_timeline_stream(initial)", &err, &input.bearer_token),
            );
        }
    };

    loop {
        match tokio::time::timeout(step_timeout, initial_sub.stream.recv_with_termination()).await {
            Ok(Ok(event)) => record_event_id(&mut seen, &mut received_ids, event.event_id),
            Ok(Err(_terminated)) => break,
            Err(_) => break,
        }
    }
    let _ = client
        .unsubscribe_timeline(EventUnsubscribeRequest {
            subscription_id: initial_sub.response.subscription_id,
        })
        .await;

    let last_before_recovery = received_ids.last().cloned();
    let recovery = match client
        .recover_timeline(RecoverTimelineRequest {
            session_id: input.session_id.clone(),
            after_event_id: last_before_recovery,
            replay_limit: None,
        })
        .await
    {
        Ok(recovery) => recovery,
        Err(err) => {
            let _ = client.shutdown().await;
            return AdapterOutput::error(
                "recovery_failed",
                summarize_error("recover_timeline", &err, &input.bearer_token),
            );
        }
    };

    for event in recovery.replay.events {
        record_event_id(&mut seen, &mut received_ids, event.event_id);
    }
    let resume_cursor = recovery
        .replay
        .high_water_mark_event_id
        .or_else(|| received_ids.last().cloned());

    let mut resumed_sub = match client
        .open_timeline_stream(SubscribeTimelineRequest {
            session_id: input.session_id.clone(),
            turn_id: None,
            since_event_id: resume_cursor,
            replay_limit: None,
            close_when_idle: Some(false),
            close_on_terminal: None,
        })
        .await
    {
        Ok(sub) => sub,
        Err(err) => {
            let _ = client.shutdown().await;
            return AdapterOutput::error(
                "sse_resume_failed",
                summarize_error("open_timeline_stream(resumed)", &err, &input.bearer_token),
            );
        }
    };

    loop {
        match tokio::time::timeout(step_timeout, resumed_sub.stream.recv_with_termination()).await {
            Ok(Ok(event)) => record_event_id(&mut seen, &mut received_ids, event.event_id),
            Ok(Err(_terminated)) => break,
            Err(_) => break,
        }
    }
    let _ = client
        .unsubscribe_timeline(EventUnsubscribeRequest {
            subscription_id: resumed_sub.response.subscription_id,
        })
        .await;
    let _ = client.shutdown().await;

    let mut out = AdapterOutput::ok();
    out.received_event_ids = Some(received_ids);
    out
}

async fn run_project_turn(origin: &str, input: &AdapterInput, scenario: &str) -> AdapterOutput {
    let mut client = match connect_scoped(origin, input) {
        Ok(client) => client,
        Err(output) => return *output,
    };

    let Ok(start_req) = input.request::<StartTurnRequest>("project-first-turn") else {
        return AdapterOutput::error(
            "invalid_adapter_env",
            "Missing or malformed project-first-turn fixture",
        );
    };

    let result = client.start_turn(start_req).await;
    if scenario == "project-turn-admission" {
        return match result {
            Ok(ack)
                if ack.session_id == input.session_id
                    && ack.status == talos_sdk::TurnCommandStatus::Accepted =>
            {
                AdapterOutput {
                    turn_id: Some(ack.turn_id),
                    ..AdapterOutput::ok()
                }
            }
            _ => AdapterOutput::error("invalid_admission", "Expected an accepted project turn"),
        };
    }
    let write_uncertain = match result {
        Ok(_) => {
            let _ = client.shutdown().await;
            return AdapterOutput::error(
                "unexpected_write_success",
                "Expected uncertain transport drop on start_turn, but call succeeded",
            );
        }
        Err(err) if err.is_code(ErrorCode::ServiceUnavailable) => true,
        Err(err) => {
            let _ = client.shutdown().await;
            return AdapterOutput::error(
                "write_failed",
                summarize_error("start_turn", &err, &input.bearer_token),
            );
        }
    };

    let reconciled_turn_id = match client
        .get_active_turn(SessionActiveTurnRequest {
            session_id: input.session_id.clone(),
        })
        .await
    {
        Ok(resp) => resp
            .active_turn
            .map(|active| active.active_turn.identity.turn_id),
        Err(err) => {
            let _ = client.shutdown().await;
            return AdapterOutput::error(
                "reconcile_failed",
                summarize_error("get_active_turn", &err, &input.bearer_token),
            );
        }
    };

    let _ = client.shutdown().await;

    match reconciled_turn_id {
        Some(turn_id) => {
            let mut out = AdapterOutput::ok();
            out.reconciled_turn_id = Some(turn_id);
            out.write_uncertain = Some(write_uncertain);
            out
        }
        None => AdapterOutput::error(
            "reconcile_missing_turn",
            "Active turn reconciliation returned no active turn",
        ),
    }
}

async fn run_preview_cancel_and_range(
    origin: &str,
    input: &AdapterInput,
    timeout_ms: u64,
) -> AdapterOutput {
    let mut client = match connect_scoped(origin, input) {
        Ok(client) => client,
        Err(output) => return *output,
    };

    let descriptor = match client
        .prepare_file_preview(FilePreviewPrepareRequest {
            source: FilePreviewSource::File {
                file_id: "demo-file".to_string(),
                node_id: None,
            },
        })
        .await
    {
        Ok(descriptor) => descriptor,
        Err(err) => {
            let _ = client.shutdown().await;
            let mut out = AdapterOutput::error(
                "preview_prepare_failed",
                summarize_error("prepare_file_preview", &err, &input.bearer_token),
            );
            out.preview_closed = Some(false);
            return out;
        }
    };

    let range_resp = match client
        .read_file_preview_resource(
            &descriptor.preview_id,
            &descriptor.entry_path,
            Some(FilePreviewByteRange {
                start: 0,
                end: Some(15),
            }),
        )
        .await
    {
        Ok(resp) => resp,
        Err(err) => {
            let closed = client
                .close_file_preview(FilePreviewCloseRequest {
                    preview_id: descriptor.preview_id,
                })
                .await
                .map(|r| r.closed)
                .unwrap_or(false);
            let _ = client.shutdown().await;
            let mut out = AdapterOutput::error(
                "preview_range_failed",
                summarize_error("read_file_preview_resource", &err, &input.bearer_token),
            );
            out.preview_closed = Some(closed);
            return out;
        }
    };
    let range_bytes = range_resp.data.len();
    let chunk = client
        .read_file_preview(FilePreviewReadRequest {
            preview_id: descriptor.preview_id.clone(),
            resource_path: descriptor.entry_path.clone(),
            offset: 0,
            limit: 16,
        })
        .await
        .ok()
        .filter(|chunk| chunk.offset == 0)
        .and_then(|chunk| {
            base64::engine::general_purpose::STANDARD
                .decode(chunk.data_base64)
                .ok()
        });

    let wait_for_read = async {
        let Some(path) = std::env::var_os("TALOS_S3_READ_STARTED").map(std::path::PathBuf::from)
        else {
            return false;
        };
        while !path.is_file() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        true
    };
    let cancel_timeout = Duration::from_millis((timeout_ms / 2).min(3000));
    let cancelled_in_flight = tokio::select! {
        _ = client.read_file_preview(FilePreviewReadRequest {
            preview_id: descriptor.preview_id.clone(),
            resource_path: descriptor.entry_path.clone(),
            offset: range_bytes as u64,
            limit: 22,
        }) => false,
        observed = tokio::time::timeout(cancel_timeout, wait_for_read) => observed.unwrap_or(false),
    };

    let close_result = client
        .close_file_preview(FilePreviewCloseRequest {
            preview_id: descriptor.preview_id,
        })
        .await;
    let _ = client.shutdown().await;

    let preview_closed = match close_result {
        Ok(resp) => resp.closed,
        Err(err) => {
            let mut out = AdapterOutput::error(
                "preview_close_failed",
                summarize_error("close_file_preview", &err, &input.bearer_token),
            );
            out.preview_closed = Some(false);
            out.preview_range_bytes = Some(range_bytes);
            return out;
        }
    };

    if !range_resp.partial
        || range_resp.content_range.as_deref() != Some("bytes 0-15/38")
        || range_bytes != 16
        || chunk.as_deref() != Some(range_resp.data.as_ref())
    {
        return AdapterOutput::error(
            "preview_range_failed",
            "Expected the first 16 preview bytes",
        );
    }

    if !cancelled_in_flight || !preview_closed {
        let mut out = AdapterOutput::error(
            "preview_cancel_failed",
            "In-flight preview read was not cancelled or preview close returned false.",
        );
        out.preview_closed = Some(preview_closed);
        out.preview_range_bytes = Some(range_bytes);
        return out;
    }

    let mut out = AdapterOutput::ok();
    out.preview_closed = Some(preview_closed);
    out.preview_range_bytes = Some(range_bytes);
    out
}

async fn discover_relay(origin: &str, input: &AdapterInput) -> AdapterOutput {
    let mut client = match connect_scoped(origin, input) {
        Ok(client) => client,
        Err(output) => return *output,
    };

    match client.health().await {
        Ok(health) if health.status == "healthy" => {}
        Ok(_) => return AdapterOutput::error("health_failed", "Gateway is not healthy"),
        Err(err) => {
            return AdapterOutput::error(
                "health_failed",
                summarize_error("health", &err, &input.bearer_token),
            )
        }
    }
    let capabilities = match client.server_capabilities().await {
        Ok(caps) => caps,
        Err(err) => {
            let _ = client.shutdown().await;
            return AdapterOutput::error(
                "capabilities_failed",
                summarize_error("server_capabilities", &err, &input.bearer_token),
            );
        }
    };

    let _ = client.shutdown().await;

    if !capabilities.relay {
        return AdapterOutput::error(
            "unsupported_capability",
            "Server does not advertise required relay capability.",
        );
    }

    AdapterOutput::ok()
}
