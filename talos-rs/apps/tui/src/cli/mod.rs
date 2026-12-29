//! Execute one non-interactive Turn on the embedded terminal host.
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::sync::Arc;

use talos_sdk::{
    AgentAssistantTextPhase, AgentEventPayload, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockDeltaContent, AgentPendingInput, AgentToolCallArguments, ErrorCode,
    ModelSelection, TimelineEvent, UserActionParams, UserPermissionMode,
};
use talos_sdk_embedded::EmbeddedServerClient;
use talos_tui::{
    display_tool_name, selection_for_key, GatewayClient as TerminalGatewayClient,
    TerminalTurnRequest,
};
#[cfg(test)]
use tokio::sync::mpsc;
use tokio::sync::Mutex;

mod trajectory;

use talos_cli::ExecCmd;
use trajectory::ExecObservation;

pub(crate) async fn run_exec(
    client: EmbeddedServerClient,
    cmd: ExecCmd,
) -> Result<(), Box<dyn std::error::Error>> {
    let client = Arc::new(Mutex::new(client));
    let result = execute_exec_command(client.clone(), cmd).await;
    let shutdown_result = client.shutdown().await;
    result?;
    shutdown_result?;
    Ok(())
}

async fn execute_exec_command(
    client: Arc<Mutex<EmbeddedServerClient>>,
    cmd: ExecCmd,
) -> Result<(), Box<dyn std::error::Error>> {
    let trace_file = cmd.trajectory.as_ref().map(File::create_new).transpose()?;
    let transcript_file = cmd.transcript.as_ref().map(File::create_new).transpose()?;
    let mut observation = ExecObservation::new(transcript_file.is_some());
    observation.journal = cmd.events.as_ref().map(File::create_new).transpose()?;
    let result = execute_turn(client.clone(), cmd, &mut observation).await;
    eprintln!(
        "TALOS_EXEC_METRICS {}",
        serde_json::to_string(&observation.metrics)?
    );
    if let Some(file) = trace_file {
        let export = observation
            .write_exports(&mut *client.lock().await, file, transcript_file)
            .await;
        if let Err(error) = export {
            eprintln!("Unable to export execution trajectory: {error}");
            result?;
            return Err(error);
        }
    }
    result
}

async fn execute_turn(
    client: Arc<dyn TerminalGatewayClient>,
    cmd: ExecCmd,
    observation: &mut ExecObservation,
) -> Result<(), Box<dyn std::error::Error>> {
    let message = cmd.message.join(" ");
    let session = if let Some(id) = &cmd.session {
        match client.get_session(id).await {
            Ok(session) => Some(session),
            Err(error) if error.is_code(ErrorCode::ResourceNotFound) => None,
            Err(error) => return Err(error.into()),
        }
    } else {
        None
    };
    let session_id = cmd
        .session
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let native_session = session
        .as_ref()
        .is_some_and(|info| info.model_selection.agent_options.is_some());
    if native_session && cmd.dangerously_skip_permissions {
        return Err("This Agent manages its own permissions. Omit --dangerously-skip-permissions to resume the session.".into());
    }
    let model_selection = if let Some(model) = cmd.model.as_deref() {
        if native_session {
            return Err(
                "This Agent manages its own models. Omit --model to resume the session.".into(),
            );
        }
        Some(resolve_cli_model_selection(client.as_ref(), model).await?)
    } else {
        None
    };
    // Replaying a first Kernel Turn must preserve both fields in its request
    // fingerprint. A dedicated conversation owns its Provider and workspace.
    let (provider_kind, current_directory) = match session.as_ref() {
        Some(info) if info.bound_agent_id.is_some() => (None, None),
        Some(info) => (Some(info.provider_kind), info.current_directory.clone()),
        None => (
            Some(talos_sdk::AgentProviderKind::Kernel),
            current_terminal_directory(),
        ),
    };
    let mut request = TerminalTurnRequest {
        provider_kind,
        session_id,
        message,
        skills: Vec::new(),
        file_ids: Vec::new(),
        model_selection,
        current_directory,
        project_id: None,
        client_request_id: Some(match cmd.request_id.as_deref() {
            Some(request_id) if !request_id.trim().is_empty() => request_id.to_owned(),
            Some(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "request id must not be empty",
                )
                .into());
            }
            None => format!("cli-{}", uuid::Uuid::new_v4().simple()),
        }),
    }
    .build();
    if cmd.dangerously_skip_permissions {
        eprintln!(
            "WARNING: Saving Full Access for this session. Use only in disposable environments."
        );
        if session.is_some() {
            client
                .update_session_permission_mode(
                    &request.session_id,
                    Some(UserPermissionMode::FullAccess),
                )
                .await?;
        } else {
            request.user_permission_mode = Some(UserPermissionMode::FullAccess);
        }
    }
    let session_id = request.session_id.clone();
    let turn_id = client.start_turn(request).await?;
    let events = client
        .observe_turn(&session_id, Some(turn_id), None)
        .await?;
    render_timeline_events(events, observation).await
}

async fn resolve_cli_model_selection(
    client: &dyn TerminalGatewayClient,
    model_key: &str,
) -> Result<ModelSelection, Box<dyn std::error::Error>> {
    let models = client.list_models(Default::default()).await?.models;
    selection_for_key(&models, model_key, /*reasoning_effort*/ None).ok_or_else(|| {
        format!("model '{model_key}' is not available in the current model catalog").into()
    })
}

async fn render_timeline_events(
    mut events: talos_sdk::TimelineEventStream,
    observation: &mut ExecObservation,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut output_text = String::new();
    let mut output_stream = std::io::stdout();
    let mut item_phases = HashMap::new();
    let mut item_texts = HashMap::new();
    let mut written_final_items = HashSet::new();
    let mut turn_identity = None;
    let terminal_status;

    let result = loop {
        let envelope = match events.recv().await {
            Ok(envelope) => envelope,
            Err(error) => {
                terminal_status = Some("failed");
                break Err(error.into());
            }
        };
        let identity = envelope.event.identity();
        turn_identity = Some((identity.session_id.clone(), identity.turn_id.clone()));
        if let talos_sdk::TimelineEventPayload::Agent(event) = &envelope.event {
            observation.record(event)?;
        }
        match render_event(
            &envelope,
            &mut item_phases,
            &mut item_texts,
            &mut written_final_items,
            &mut output_text,
            &mut output_stream,
        ) {
            Ok(false) => {}
            Ok(true) => {
                terminal_status = Some("completed");
                break Ok(());
            }
            Err(error) if error.is::<ExecWaitingForInput>() => {
                terminal_status = Some("waiting");
                break Err(error);
            }
            Err(error) => {
                terminal_status = Some("failed");
                break Err(error);
            }
        }
    };

    if !output_text.is_empty() && !output_text.ends_with('\n') {
        println!();
    }
    if let (Some(status), Some((session_id, turn_id))) = (terminal_status, turn_identity.as_ref()) {
        print_exec_result(session_id, turn_id, status);
    }

    result
}

#[derive(Debug)]
pub(crate) struct ExecWaitingForInput;

impl ExecWaitingForInput {
    pub(crate) const EXIT_CODE: u8 = 3;
}

impl std::fmt::Display for ExecWaitingForInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Turn is waiting for input.")
    }
}

impl std::error::Error for ExecWaitingForInput {}

fn waiting_input_line(session_id: &str, turn_id: &str, pending: &AgentPendingInput) -> String {
    let request = serde_json::to_string(pending).unwrap_or_else(|_| "{}".to_owned());
    match pending {
        AgentPendingInput::Message { action_id, .. } => format!(
            "WAITING_FOR_INPUT session={session_id} turn={turn_id} kind=message action_id={action_id} request={request}"
        ),
        AgentPendingInput::UserAction { action } => {
            let (kind, tool_name) = match &action.params {
                UserActionParams::SandboxApproval(params) => {
                    ("approval", params.tool_name.as_str())
                }
                UserActionParams::ExternalPermission(params) => ("external_permission", params.title.as_str()),
                UserActionParams::Question(_) => ("question", "AskUserQuestion"),
                UserActionParams::Form(params) => ("form", params.title.as_str()),
                UserActionParams::DynamicToolResult(params) => {
                    ("user_action", params.tool_name.as_str())
                }
            };
            format!(
                "WAITING_FOR_INPUT session={session_id} turn={turn_id} kind={kind} tool={tool_name} call_id={} action_id={} request={request}",
                action.call_id, action.action_id,
            )
        }
    }
}

fn report_waiting_input(session_id: &str, turn_id: &str, pending: &AgentPendingInput) {
    eprintln!("{}", waiting_input_line(session_id, turn_id, pending));
}

fn exec_result_line(session_id: &str, turn_id: &str, status: &str) -> String {
    serde_json::json!({
        "sessionId": session_id,
        "turnId": turn_id,
        "status": status,
    })
    .to_string()
}

fn print_exec_result(session_id: &str, turn_id: &str, status: &str) {
    println!("{}", exec_result_line(session_id, turn_id, status));
}

fn render_event(
    envelope: &TimelineEvent,
    item_phases: &mut HashMap<String, AgentAssistantTextPhase>,
    item_texts: &mut HashMap<String, String>,
    written_final_items: &mut HashSet<String>,
    output_text: &mut String,
    output_stream: &mut std::io::Stdout,
) -> Result<bool, Box<dyn std::error::Error>> {
    let event = match &envelope.event {
        talos_sdk::TimelineEventPayload::Agent(event) => event,
        talos_sdk::TimelineEventPayload::SystemNotice(notice) => {
            eprintln!(
                "NOTICE {:?}: {}",
                notice.notice.level,
                notice.notice.message()
            );
            return Ok(false);
        }
    };
    match &event.payload {
        AgentEventPayload::MessageSnapshot(message) => {
            for block in &message.blocks {
                if let AgentMessageBlockContent::AssistantText(assistant) = &block.content {
                    item_phases.insert(block.block_id.clone(), assistant.phase);
                    item_texts.insert(block.block_id.clone(), assistant.text.clone());
                }
                render_started_block(block);
            }
        }
        AgentEventPayload::MessageBlockStarted(payload) => {
            if let AgentMessageBlockContent::AssistantText(assistant) = &payload.block.content {
                item_phases.insert(payload.block.block_id.clone(), assistant.phase);
                item_texts.insert(payload.block.block_id.clone(), assistant.text.clone());
            }
            render_started_block(&payload.block);
        }
        AgentEventPayload::MessageBlockDelta(payload) => match &payload.delta {
            AgentMessageBlockDeltaContent::Text(text) => {
                item_texts
                    .entry(payload.block_id.clone())
                    .or_default()
                    .push_str(text);
                if item_phases.get(&payload.block_id) == Some(&AgentAssistantTextPhase::FinalAnswer)
                {
                    output_text.push_str(text);
                    written_final_items.insert(payload.block_id.clone());
                    write!(output_stream, "{}", text)?;
                    output_stream.flush()?;
                } else if !text.trim().is_empty() {
                    eprintln!("TIMELINE_TEXT block={} {}", payload.block_id, text);
                }
            }
            AgentMessageBlockDeltaContent::AssistantTextPhase(phase) => {
                item_phases.insert(payload.block_id.clone(), *phase);
                if *phase == AgentAssistantTextPhase::FinalAnswer
                    && !written_final_items.contains(&payload.block_id)
                {
                    if let Some(text) = item_texts.get(&payload.block_id) {
                        written_final_items.insert(payload.block_id.clone());
                        output_text.push_str(text);
                        write!(output_stream, "{}", text)?;
                        output_stream.flush()?;
                    }
                }
            }
            AgentMessageBlockDeltaContent::ToolCallArguments(arguments) => {
                eprintln!(
                    "TOOL_CALL_ARGS_DELTA block={} delta={}",
                    payload.block_id, arguments.json_fragment
                );
            }
            AgentMessageBlockDeltaContent::ToolProgress(progress) => {
                eprintln!(
                    "TOOL_CALL_PROGRESS block={} kind={:?} message={}",
                    payload.block_id, progress.kind, progress.text
                );
            }
            AgentMessageBlockDeltaContent::ContextCompaction(delta) => {
                eprintln!(
                    "CONTEXT_COMPACTION block={} stage={:?} outcome={:?} message={}",
                    payload.block_id,
                    delta.stage,
                    delta.outcome,
                    delta.message.as_deref().unwrap_or("")
                );
            }
        },
        AgentEventPayload::MessageBlockCompleted(payload) => {
            if let AgentMessageBlockContent::ToolResult(result) = &payload.block.content {
                eprintln!(
                    "TOOL_CALL_COMPLETED call_id={} tool={} internal={} is_error={} metrics={}",
                    result.call_id,
                    display_tool_name(&result.tool_name),
                    result.tool_name,
                    result.is_error,
                    serde_json::to_string(&result.metrics)?
                );
            }
            if let AgentMessageBlockContent::ContextCompaction(compaction) = &payload.block.content
            {
                eprintln!(
                    "CONTEXT_COMPACTION_COMPLETED block={} metrics={}",
                    payload.block.block_id,
                    serde_json::to_string(&compaction.metrics)?
                );
            }
            if let AgentMessageBlockContent::AssistantText(assistant) = &payload.block.content {
                if assistant.phase == AgentAssistantTextPhase::FinalAnswer
                    && !written_final_items.contains(&payload.block.block_id)
                {
                    written_final_items.insert(payload.block.block_id.clone());
                    let text = &assistant.text;
                    output_text.push_str(text);
                    write!(output_stream, "{}", text)?;
                    output_stream.flush()?;
                }
            }
        }
        AgentEventPayload::TurnFailed(payload) => {
            return Err(payload.error.message.clone().into());
        }
        AgentEventPayload::TurnCompleted(_) => {
            return Ok(true);
        }
        AgentEventPayload::WaitingForInput(pending) => {
            report_waiting_input(&event.identity.session_id, &event.identity.turn_id, pending);
            return Err(ExecWaitingForInput.into());
        }
        AgentEventPayload::TurnStarted(_)
        | AgentEventPayload::MessageStarted(_)
        | AgentEventPayload::MessageCompleted(_)
        | AgentEventPayload::UserActionRequested(_)
        | AgentEventPayload::SteeringSubmitted(_)
        | AgentEventPayload::MetricsUpdated(_) => {}
    }
    Ok(false)
}

fn render_started_block(block: &AgentMessageBlock) {
    match &block.content {
        AgentMessageBlockContent::Reasoning(_) => {
            eprintln!("THINKING block={}", block.block_id);
        }
        AgentMessageBlockContent::ExecutionSummary(summary) => {
            if !summary.text.trim().is_empty() {
                eprintln!("SUMMARY {}", summary.text);
            }
        }
        AgentMessageBlockContent::ContextCompaction(compaction) => {
            eprintln!(
                "CONTEXT_COMPACTION_STARTED block={} stage={:?} message={}",
                block.block_id,
                compaction.stage,
                compaction.message.as_deref().unwrap_or("")
            );
        }
        AgentMessageBlockContent::ToolCall(tool) => {
            let arguments = match &tool.arguments {
                AgentToolCallArguments::Streaming { json_fragment } => json_fragment.as_str(),
                AgentToolCallArguments::Complete { .. } => "<complete>",
            };
            eprintln!(
                "TOOL_CALL_STARTED name={} internal={} call_id={} block={} arguments={}",
                display_tool_name(&tool.name),
                tool.name,
                tool.call_id,
                block.block_id,
                arguments
            );
        }
        _ => {}
    }
}

fn current_terminal_directory() -> Option<std::path::PathBuf> {
    std::env::current_dir().ok()
}

#[cfg(test)]
#[path = "cli_tests.rs"]
mod tests;
