//! Talos terminal command mode.
//!
//! This module provides non-interactive terminal commands through the same
//! embedded runtime and TUI gateway adapter used by interactive mode.

use clap::Parser;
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

mod automation;
mod plugin;
mod trajectory;
mod types;

use trajectory::ExecObservation;
use types::{Cli, Commands, ExecCmd, ModelsCmd, SessionCommands};

pub(crate) enum TerminalMode {
    Tui,
    Command(Commands),
}

pub(crate) fn session_ownership(mode: &TerminalMode) -> talos_base::SessionOwnershipPolicy {
    let kind = match mode {
        TerminalMode::Tui => talos_error::SessionOwnerKind::Tui,
        TerminalMode::Command(Commands::Exec(_)) => talos_error::SessionOwnerKind::Exec,
        TerminalMode::Command(_) => talos_error::SessionOwnerKind::Cli,
    };
    talos_base::SessionOwnershipPolicy { kind }
}

/// Only these management commands need the existing local execution journal.
pub(crate) fn needs_execution_management(command: &Commands) -> bool {
    matches!(
        command,
        Commands::Goal(_) | Commands::Loop(_) | Commands::Automation(_) | Commands::Session(_)
    )
}

/// Product management commands coexist with the foreground executor.
pub(crate) fn product_only(command: &Commands) -> bool {
    match command {
        Commands::Session(_) | Commands::Models(_) | Commands::Status => true,
        Commands::Goal(command) => !matches!(
            command.command,
            Some(types::GoalCommands::Start { .. } | types::GoalCommands::Resume)
        ),
        Commands::Loop(command) => {
            !matches!(command.command, Some(types::LoopCommands::Start { .. }))
        }
        Commands::Automation(command) => {
            matches!(command.command, types::AutomationCommands::List { .. })
        }
        _ => false,
    }
}

pub(crate) fn parse_terminal_mode() -> TerminalMode {
    let cli = Cli::parse();
    match cli.command {
        None | Some(Commands::Tui) => TerminalMode::Tui,
        Some(command) => TerminalMode::Command(command),
    }
}

pub(crate) async fn run_cli_with_client(
    command: Commands,
    mut client: EmbeddedServerClient,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Commands::Plugin(command) = command {
        let result = plugin::execute(&mut client, command).await;
        let shutdown_result = talos_sdk::GatewayClient::shutdown(&mut client).await;
        let response = result?;
        shutdown_result?;
        println!("{}", serde_json::to_string_pretty(&response)?);
        return Ok(());
    }
    let client = Arc::new(Mutex::new(client));
    let result = match command {
        Commands::Exec(cmd) => execute_exec_command(client.clone(), cmd).await,
        Commands::Models(cmd) => execute_models_command(client.clone(), cmd).await,
        Commands::Session(cmd) => execute_session_command(client.clone(), cmd).await,
        Commands::Status => execute_status_command(client.clone()).await,
        Commands::Goal(cmd) => {
            run_foreground_result(client.clone(), automation::goal(client.clone(), cmd).await).await
        }
        Commands::Loop(cmd) => {
            run_foreground_result(
                client.clone(),
                automation::loop_task(client.clone(), cmd).await,
            )
            .await
        }
        Commands::Automation(cmd) => {
            print_automation_result(automation::management(client.clone(), cmd).await)
        }
        Commands::Tui | Commands::Plugin(_) => unreachable!(),
    };
    let shutdown_result = client.shutdown().await;
    result?;
    shutdown_result?;
    Ok(())
}

async fn run_foreground_result(
    client: Arc<Mutex<EmbeddedServerClient>>,
    result: talos_error::TalosResult<automation::CommandOutput>,
) -> Result<(), Box<dyn std::error::Error>> {
    let output = result?;
    println!("{}", serde_json::to_string_pretty(&output.value)?);
    if let Some((session, object)) = output.foreground {
        eprintln!("Keeping this embedded automation owner in the foreground. Keep this process running; Ctrl-C retains the existing process termination behavior.");
        // The observer stays read-only. This explicit command owns progression
        // until it observes completion or exits, without starting a host scheduler.
        let owner = client.lock().await.request_handle();
        let observer =
            talos_tui::wait_for_session_automation(client, session.clone(), object.clone());
        tokio::pin!(observer);
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tick.tick().await;
        loop {
            tokio::select! {
                biased;
                result = &mut observer => {
                    result?;
                    break;
                }
                _ = tick.tick() => {
                    if let Err(error) = owner.advance_foreground_automation(&session, &object).await {
                        if !error.is_code(ErrorCode::SessionHeld)
                            && !error.is_code(ErrorCode::ActiveTurnRunning)
                        {
                            return Err(error.into());
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn print_automation_result(
    result: talos_error::TalosResult<serde_json::Value>,
) -> Result<(), Box<dyn std::error::Error>> {
    println!("{}", serde_json::to_string_pretty(&result?)?);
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

async fn execute_models_command(
    client: Arc<dyn TerminalGatewayClient>,
    cmd: ModelsCmd,
) -> Result<(), Box<dyn std::error::Error>> {
    let models = client.list_models(Default::default()).await?.models;
    if cmd.format == "json" {
        println!("{}", serde_json::to_string_pretty(&models)?);
    } else {
        println!("Available models:");
        for (i, model) in models.iter().enumerate() {
            println!("{}. {} ({})", i, model.model.id, model.provider);
        }
    }
    Ok(())
}

async fn execute_session_command(
    client: Arc<dyn TerminalGatewayClient>,
    cmd: SessionCommands,
) -> Result<(), Box<dyn std::error::Error>> {
    match cmd {
        SessionCommands::List { limit } => {
            let sessions = client.list_sessions().await?;
            println!("Active Sessions:");
            for (i, session) in sessions.iter().take(limit).enumerate() {
                println!(
                    "{}. ID: {} | Model: {}:{} | Messages: {}",
                    i,
                    session.id,
                    session.model_selection.model_ref.provider,
                    session.model_selection.model_ref.id,
                    session.message_count
                );
            }
        }
        SessionCommands::Info { session_id } => {
            let session = client.get_session(&session_id).await?;
            println!("Session Info:");
            println!("  ID: {}", session.id);
            println!(
                "  Model: {}:{}",
                session.model_selection.model_ref.provider, session.model_selection.model_ref.id
            );
            println!("  Messages: {}", session.message_count);
        }
        SessionCommands::SetModel { session_id, model } => {
            let model_selection = resolve_cli_model_selection(client.as_ref(), &model).await?;
            let session = client
                .update_session_model_selection(&session_id, &model_selection)
                .await?;
            println!("Session model updated:");
            println!("  ID: {}", session.id);
            println!(
                "  Model: {}:{}",
                session.model_selection.model_ref.provider, session.model_selection.model_ref.id
            );
        }
    }
    Ok(())
}

async fn execute_status_command(
    client: Arc<Mutex<EmbeddedServerClient>>,
) -> Result<(), Box<dyn std::error::Error>> {
    // Status only needs the primary Session count, even when Server owns the execution runtime.
    let session_count = client.lock().await.local_session_count().await?;
    let models = client.list_models(Default::default()).await?.models;
    println!("Status: Talos runtime accessible");
    println!("Active sessions: {session_count}");
    println!("Available models: {}", models.len());
    Ok(())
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
