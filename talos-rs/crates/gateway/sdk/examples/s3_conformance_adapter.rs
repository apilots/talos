//! S3 behavioral conformance adapter for the Rust `talos-sdk` remote HTTP client.
//!
//! Invokes only public `talos_sdk` APIs (`AppServerClient::connect_computer_http`,
//! `GatewayClient`, and `AppServerClient` capability/preview methods) against
//! `TALOS_S3_ORIGIN`. Never uses hand-written HTTP, mocks, or unsupported-to-success
//! conversions.

use std::collections::HashSet;
use std::time::Duration;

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

#[derive(Serialize)]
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
            error_code: None,
            reason: None,
            late_reply_discarded: None,
            received_event_ids: None,
            reconciled_turn_id: None,
            admitted_turn_id: None,
            write_uncertain: None,
            preview_closed: None,
            preview_range_bytes: None,
        }
    }

    fn error(code: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            status: "error",
            error_code: Some(code.into()),
            reason: Some(reason.into()),
            late_reply_discarded: None,
            received_event_ids: None,
            reconciled_turn_id: None,
            admitted_turn_id: None,
            write_uncertain: None,
            preview_closed: None,
            preview_range_bytes: None,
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
        "target-isolation-and-logout" => {
            run_target_isolation_and_logout(&origin, &input, timeout_ms).await
        }
        "history-and-timeline-resume" => {
            run_history_and_timeline_resume(&origin, &input, timeout_ms).await
        }
        "write-uncertain-reconcile" => run_write_uncertain_reconcile(&origin, &input).await,
        "retry-admission" => {
            let mut client = match connect_scoped(&origin, &input) {
                Ok(client) => client,
                Err(output) => return *output,
            };
            let Some(request) = input
                .case_payloads
                .get("retry-user-message")
                .and_then(|value| serde_json::from_value(value.clone()).ok())
            else {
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
        "supported-relay-discovery" | "unsupported-method-or-version" => {
            discover_relay(&origin, &input).await
        }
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

    let sub_id = sub.response.subscription_id.clone();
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

    let unsubscribed = match client
        .unsubscribe_timeline(EventUnsubscribeRequest {
            subscription_id: sub_id,
        })
        .await
    {
        Ok(resp) => resp.unsubscribed,
        Err(err) => {
            let _ = client.shutdown().await;
            return AdapterOutput::error(
                "unsubscribe_failed",
                summarize_error("unsubscribe_timeline", &err, &input.bearer_token),
            );
        }
    };
    drop(sub);

    if let Err(err) = client.auth_logout(AuthLogoutRequest {}).await {
        let _ = client.shutdown().await;
        return AdapterOutput::error(
            "logout_failed",
            summarize_error("auth_logout", &err, &input.bearer_token),
        );
    }

    let _ = client.shutdown().await;

    let mut out = AdapterOutput::ok();
    out.late_reply_discarded = Some(unsubscribed);
    out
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

async fn run_write_uncertain_reconcile(origin: &str, input: &AdapterInput) -> AdapterOutput {
    let mut client = match connect_scoped(origin, input) {
        Ok(client) => client,
        Err(output) => return *output,
    };

    let Some(raw_start) = input.case_payloads.get("project-first-turn") else {
        return AdapterOutput::error(
            "invalid_adapter_env",
            "Missing casePayloads.project-first-turn",
        );
    };
    let mut start_req: StartTurnRequest = match serde_json::from_value(raw_start.clone()) {
        Ok(req) => req,
        Err(err) => {
            return AdapterOutput::error(
                "invalid_adapter_env",
                format!("Invalid StartTurnRequest fixture: {err}"),
            );
        }
    };
    start_req.node_id = Some(input.target_computer.clone());
    start_req.session_id = input.session_id.clone();

    let write_uncertain = match client.start_turn(start_req).await {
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

    let cancel_timeout = Duration::from_millis((timeout_ms / 25).clamp(80, 150));
    let cancelled_in_flight = tokio::time::timeout(
        cancel_timeout,
        client.read_file_preview(FilePreviewReadRequest {
            preview_id: descriptor.preview_id.clone(),
            resource_path: descriptor.entry_path.clone(),
            offset: range_bytes as u64,
            limit: 22,
        }),
    )
    .await
    .is_err();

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
