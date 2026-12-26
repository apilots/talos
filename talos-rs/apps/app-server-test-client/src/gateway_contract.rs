//! The same public commands and durable observations for all four transports.
use std::{env, fs, path::PathBuf, time::Duration};

use anyhow::{ensure, Context, Result};
use talos_agent::AgentEventReducer;
use talos_sdk::{
    AgentEventPayload as Event, AgentInterruptOutcome, AgentMessage,
    AgentMessageBlockContent as Block, AgentMessageBlockDeltaContent, AgentPendingInput,
    AgentRunResult, AgentStopReason, AgentTurnRef, AppServerClient, AppServerClientConfig,
    ContextCompactionOutcome, ErrorCode, GatewayClient, InterruptTurnRequest, QuestionAnswer,
    RecoverTimelineRequest, SessionCompactRequest, SessionHistoryRequest, SessionHistoryTurn,
    SubmitTurnInput, SubmitTurnInputRequest, SubscribeTimelineRequest, TalosContentItem,
    TimelineEvent, UserActionParams, UserActionResponse, UserPermissionMode,
};

use crate::{automation_e2e_support::human_message, start_turn_request};

pub(super) async fn run() -> Result<()> {
    match env::var("GATEWAY_TRANSPORT")?.as_str() {
        "embedded" => {
            let server = talos_base::run_embedded_app_server(None).await?;
            let _logging = server.log_guard;
            let client =
                talos_sdk_embedded::EmbeddedServerClient::from_runtime(server.runtime).await?;
            exercise(client).await
        }
        "stdio" => {
            let client = AppServerClient::connect(AppServerClientConfig {
                app_server_bin: env::var("TALOS_APP_SERVER_BIN")?,
                client_name: "gateway-contract".into(),
                client_version: env!("CARGO_PKG_VERSION").into(),
                actor_credentials: None,
                use_cloud_session_cache: false,
            })
            .await?;
            exercise(client).await
        }
        "http" | "relay" => {
            let client = AppServerClient::connect_computer_http(
                &env::var("GATEWAY_ENDPOINT")?,
                env::var("GATEWAY_TOKEN")?,
                env::var("GATEWAY_NODE")?,
                None,
            )?;
            exercise(client).await
        }
        _ => anyhow::bail!("unknown gateway transport"),
    }
}

async fn exercise(mut client: impl GatewayClient) -> Result<()> {
    let result = tokio::time::timeout(Duration::from_secs(90), contract(&mut client)).await;
    client.shutdown().await?;
    result?
}

async fn contract(client: &mut impl GatewayClient) -> Result<()> {
    let dir = PathBuf::from(env::var("GATEWAY_EVIDENCE")?);
    let reconnect = env::var("GATEWAY_PHASE")? == "reconnect";
    for prompt in ["stream", "tool", "question", "cancel", "failure"] {
        let path = dir.join(format!("{prompt}.json"));
        eprintln!("gateway contract: {prompt} reconnect={reconnect}");
        if reconnect {
            let expected: Vec<SessionHistoryTurn> = serde_json::from_slice(&fs::read(path)?)?;
            let actual = history(client, &expected[0].identity.session_id).await?;
            ensure!(
                actual == expected,
                "canonical history changed after reconnect"
            );
        } else {
            let session = uuid::Uuid::new_v4().to_string();
            turn(client, &session, prompt).await?;
            if prompt == "stream" {
                client
                    .compact_session(SessionCompactRequest {
                        session_id: session.clone(),
                    })
                    .await?;
                turn(client, &session, "continue").await?;
            }
            let turns = history(client, &session).await?;
            ensure!(
                turns.len() == if prompt == "stream" { 3 } else { 1 },
                "unexpected history size"
            );
            if prompt == "stream" {
                ensure!(
                    turns.iter().any(applied_compaction),
                    "missing applied compaction"
                );
            }
            fs::write(path, serde_json::to_vec(&turns)?)?;
        }
    }
    Ok(())
}

fn applied_compaction(turn: &SessionHistoryTurn) -> bool {
    let AgentRunResult::Completed(output) = &turn.result else {
        return false;
    };
    output
        .messages
        .iter()
        .flat_map(|message| &message.blocks)
        .any(|block| {
            matches!(&block.content, Block::ContextCompaction(item)
            if item.outcome == Some(ContextCompactionOutcome::Applied))
        })
}

async fn history(
    client: &mut impl GatewayClient,
    session: &str,
) -> Result<Vec<SessionHistoryTurn>> {
    let history = client
        .get_session_history(SessionHistoryRequest {
            session_id: session.into(),
            passive: true,
            sort: None,
            cursor: None,
            limit: Some(100),
        })
        .await?;
    ensure!(
        history.next_cursor.is_none(),
        "unexpected history pagination"
    );
    let recovery = client
        .recover_timeline(RecoverTimelineRequest {
            session_id: session.into(),
            after_event_id: None,
            replay_limit: Some(200),
        })
        .await?;
    ensure!(
        recovery.active_turn.is_none() && recovery.replay.next_cursor.is_none(),
        "incomplete recovery"
    );
    let terminals: Vec<_> = recovery
        .replay
        .events
        .iter()
        .filter(|item| {
            item.event
                .agent_event()
                .is_some_and(|event| event.payload.is_terminal())
        })
        .collect();
    ensure!(
        terminals.len() == history.data.len(),
        "settlement count differs from history"
    );
    for item in &history.data {
        let matching: Vec<_> = terminals
            .iter()
            .filter(|t| t.event.identity() == &item.identity)
            .collect();
        ensure!(
            matching.len() == 1 && matching[0].event_seq == item.completed_event_seq,
            "expected one durable settlement per Turn"
        );
    }
    Ok(history.data)
}

async fn turn(client: &mut impl GatewayClient, session: &str, prompt: &str) -> Result<()> {
    let mut request = start_turn_request(session, prompt, None);
    request.user_permission_mode = Some(UserPermissionMode::FullAccess);
    let ack = client.start_turn(request).await?;
    let identity = AgentTurnRef::new(session, ack.turn_id);
    let mut sub = client
        .open_timeline_stream(SubscribeTimelineRequest {
            session_id: session.into(),
            turn_id: Some(identity.turn_id.clone()),
            since_event_id: None,
            replay_limit: Some(100),
            close_when_idle: None,
            close_on_terminal: Some(true),
        })
        .await?;
    let mut live = AgentEventReducer::new(identity.clone());
    let mut text = String::new();
    let mut resumed = false;
    let terminal = loop {
        let item = sub.stream.recv().await?;
        ensure!(
            item.event.identity() == &identity,
            "stream crossed Turn boundary"
        );
        let Some(event) = item.event.agent_event() else {
            continue;
        };
        live.apply(event.clone())
            .context("invalid live event sequence")?;
        match &event.payload {
            Event::MessageBlockDelta(delta) => {
                if let AgentMessageBlockDeltaContent::Text(part) = &delta.delta {
                    text.push_str(part);
                    if prompt == "cancel" && !part.is_empty() && text == "partial" {
                        let response = client
                            .interrupt_turn(InterruptTurnRequest {
                                identity: identity.clone(),
                            })
                            .await?;
                        ensure!(
                            response.identity == identity
                                && response.outcome == AgentInterruptOutcome::Cancelled,
                            "interrupt did not confirm cancellation"
                        );
                    }
                }
            }
            Event::WaitingForInput(input) => {
                ensure!(prompt == "question" && !resumed, "unexpected input request");
                answer(client, &identity, input).await?;
                resumed = true;
            }
            payload if payload.is_terminal() => break item,
            _ => {}
        }
    };
    ensure!(resumed == (prompt == "question"), "missing WaitingForInput");
    let turns = history(client, session).await?;
    let settled = turns
        .iter()
        .find(|item| item.identity == identity)
        .context("missing history")?;
    let messages = match &settled.result {
        AgentRunResult::Completed(output) => &output.messages,
        AgentRunResult::Failed(output) => &output.messages,
    };
    ensure!(
        &live.into_checkpoint().messages == messages,
        "live messages differ from history"
    );
    check_result(prompt, &text, &terminal, settled)
}

async fn answer(
    client: &mut impl GatewayClient,
    identity: &AgentTurnRef,
    input: &AgentPendingInput,
) -> Result<()> {
    let AgentPendingInput::UserAction { action } = input else {
        anyhow::bail!("expected a pending user action");
    };
    let UserActionParams::Question(question) = &action.params else {
        anyhow::bail!("expected a question");
    };
    ensure!(
        action.call_id == "call_question"
            && question.header == "Next"
            && question.question == "Which action?",
        "wrong pending question"
    );
    let ids: Vec<_> = question
        .options
        .iter()
        .map(|option| option.id.as_str())
        .collect();
    ensure!(ids == ["plan", "run"], "wrong question options");
    let selected = question
        .options
        .iter()
        .find(|option| option.label == "Plan")
        .context("missing Plan option")?;
    let response = client
        .submit_turn_input(SubmitTurnInputRequest {
            identity: identity.clone(),
            client_request_id: None,
            input: SubmitTurnInput::UserActionResponse {
                action_id: action.action_id.clone(),
                response: UserActionResponse::Question(QuestionAnswer::SelectedOption {
                    option_id: selected.id.clone(),
                }),
            },
        })
        .await?;
    ensure!(&response.identity == identity, "answer changed Turn");
    Ok(())
}

fn check_result(
    prompt: &str,
    text: &str,
    terminal: &TimelineEvent,
    settled: &SessionHistoryTurn,
) -> Result<()> {
    ensure!(
        terminal.event_seq == settled.completed_event_seq,
        "wrong terminal cursor"
    );
    let payload = &terminal
        .event
        .agent_event()
        .context("missing execution event")?
        .payload;
    match (&settled.result, payload) {
        (AgentRunResult::Failed(output), Event::TurnFailed(failure)) => {
            ensure!(
                text == if prompt == "cancel" { "partial" } else { "" },
                "wrong partial output"
            );
            let expected = match prompt {
                "cancel" => ErrorCode::Cancelled,
                "failure" => ErrorCode::ProviderUnavailable,
                _ => anyhow::bail!("unexpected failure: {:?}", failure.error.code),
            };
            ensure!(
                failure == &output.failure && failure.error.code == expected,
                "wrong failure: {:?}",
                failure.error.code
            );
            ensure!(
                human_message(&output.messages, prompt).is_some(),
                "lost failed input"
            );
        }
        (AgentRunResult::Completed(output), Event::TurnCompleted(completion)) => {
            ensure!(
                !matches!(prompt, "cancel" | "failure")
                    && completion == &output.completion
                    && completion.stop_reason == AgentStopReason::EndTurn,
                "wrong completion"
            );
            ensure!(
                human_message(&output.messages, prompt).is_some(),
                "lost input"
            );
            check_output(prompt, text, &output.messages)?;
        }
        _ => anyhow::bail!("stream/history terminal mismatch"),
    }
    Ok(())
}

fn check_output(prompt: &str, text: &str, messages: &[AgentMessage]) -> Result<()> {
    let mut reply = String::new();
    let mut calls = Vec::new();
    let mut tools = Vec::new();
    for block in messages.iter().flat_map(|m| &m.blocks) {
        match &block.content {
            Block::AssistantText(value) => reply.push_str(&value.text),
            Block::ToolCall(call) => calls.push((call.call_id.as_str(), call.name.as_str())),
            Block::ToolResult(result) => {
                ensure!(!result.is_error, "tool failed");
                let matches_output = result.content.iter().any(|item| match item {
                    TalosContentItem::BashOutput {
                        exit_code, stdout, ..
                    } => prompt == "tool" && *exit_code == Some(0) && stdout == "gateway-tool-ok",
                    TalosContentItem::Json { value } => {
                        prompt == "question" && value.as_inner()["answer"]["optionId"] == "plan"
                    }
                    _ => false,
                });
                ensure!(matches_output, "incorrect tool result in history");
                tools.push((result.call_id.as_str(), result.tool_name.as_str()));
            }
            _ => {}
        }
    }
    let expected: &[(&str, &str)] = match prompt {
        "tool" => &[("call_tool", "Bash")],
        "question" => &[("call_question", "AskUserQuestion")],
        _ => &[],
    };
    ensure!(
        calls == expected && tools == expected,
        "wrong tool calls or results"
    );
    ensure!(
        reply == format!("confirmed {prompt}") && reply == text,
        "stream/history reply mismatch"
    );
    Ok(())
}
