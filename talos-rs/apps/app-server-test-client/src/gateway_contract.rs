//! The same public commands and durable observations for all four transports.
use std::sync::Arc;
use std::{env, fs, path::PathBuf, time::Duration};

use anyhow::{ensure, Context, Result};
use talos_agent::AgentEventReducer;
use talos_app_protocol::events::SubscriptionTerminatedReason;
use talos_sdk::{
    ActiveTurnState, AgentEventPayload as Event, AgentInterruptOutcome, AgentMessage,
    AgentMessageBlockContent as Block, AgentMessageBlockDeltaContent, AgentPendingInput,
    AgentRunResult, AgentStopReason, AgentTurnRef, AppServerClient, ContextCompactionOutcome,
    ErrorCode, EventUnsubscribeRequest, GatewayClient, InterruptTurnRequest, QuestionAnswer,
    RecoverTimelineRequest, SessionActiveTurnRequest, SessionCompactRequest, SessionHistoryRequest,
    SessionHistoryTurn, SubmitTurnInput, SubmitTurnInputRequest, SubscribeTimelineRequest,
    TalosContentItem, TimelineEvent, TimelineStreamSubscription, UserActionParams,
    UserActionResponse, UserPermissionMode,
};

use crate::{
    automation_e2e_support::human_message, connect_embedded, connect_stdio, start_turn_request,
};

pub(super) async fn run() -> Result<()> {
    match env::var("GATEWAY_TRANSPORT")?.as_str() {
        "embedded" => {
            let (_logging, client) = connect_embedded().await?;
            exercise(client).await
        }
        "stdio" => {
            let client = connect_stdio(
                &env::var("TALOS_APP_SERVER_BIN")?,
                "gateway-contract",
                false,
            )
            .await?;
            exercise(client).await
        }
        "http" => {
            let client = AppServerClient::connect_computer_http(
                &env::var("GATEWAY_ENDPOINT")?,
                env::var("GATEWAY_TOKEN")?,
                env::var("GATEWAY_NODE")?,
                None,
            )?;
            exercise(client).await
        }
        "relay" => {
            use talos_sdk::computer_routes::{
                ComputerRouteConfig, EnrolledDevice, ReqwestRouteTransport,
            };

            let endpoint = env::var("GATEWAY_ENDPOINT")?;
            let node = env::var("GATEWAY_NODE")?;
            let key = fs::read(env::var("GATEWAY_DEVICE_KEY_FILE")?)?;
            let device = EnrolledDevice::automatic(&key, node.clone())
                .map_err(|_| anyhow::anyhow!("Invalid gateway device key"))?;
            let config = ComputerRouteConfig::new(
                &endpoint,
                &endpoint,
                env::var("GATEWAY_ACCOUNT_ID")?,
                node,
                device.device_key_id(),
                env::var("GATEWAY_TOKEN")?,
            );
            let ca = fs::read(env::var("GATEWAY_CA_FILE")?)?;
            let transport =
                ReqwestRouteTransport::new(Some(&ca), None, None, Duration::from_secs(10))?;
            let client = AppServerClient::connect_computer_routes(
                config,
                Arc::new(device),
                Arc::new(transport),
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
            let actual = history(client, &expected[0].identity.session_id, &[]).await?;
            ensure!(
                actual == expected,
                "canonical history changed after reconnect"
            );
        } else {
            let session = uuid::Uuid::new_v4().to_string();
            let mut turns = turn(client, &session, prompt).await?;
            if prompt == "stream" {
                client
                    .compact_session(SessionCompactRequest {
                        session_id: session.clone(),
                    })
                    .await?;
                turns = turn(client, &session, "continue").await?;
                ensure!(turns.len() == 3, "unexpected history size after compaction");
                ensure!(
                    turns.iter().any(applied_compaction),
                    "missing applied compaction"
                );
            } else {
                ensure!(turns.len() == 1, "unexpected history size");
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
    observed: &[TimelineEvent],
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
    if let Some(first) = observed.first() {
        let durable = recovery
            .replay
            .events
            .iter()
            .filter(|item| item.event.identity() == first.event.identity());
        ensure!(
            durable.eq(observed),
            "stream contains missing, duplicate or reordered Timeline events"
        );
    }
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

async fn subscribe(
    client: &mut impl GatewayClient,
    identity: &AgentTurnRef,
    since_event_id: Option<String>,
) -> Result<TimelineStreamSubscription> {
    Ok(client
        .open_timeline_stream(SubscribeTimelineRequest {
            session_id: identity.session_id.clone(),
            turn_id: Some(identity.turn_id.clone()),
            since_event_id,
            replay_limit: Some(100),
            close_when_idle: None,
            close_on_terminal: Some(true),
        })
        .await?)
}

async fn reconnect(
    client: &mut impl GatewayClient,
    sub: TimelineStreamSubscription,
    cursor: &TimelineEvent,
    pending: Option<&AgentPendingInput>,
) -> Result<TimelineStreamSubscription> {
    let identity = cursor.event.identity();
    let subscription_id = sub.response.subscription_id.clone();
    let closed = client
        .unsubscribe_timeline(EventUnsubscribeRequest {
            subscription_id: subscription_id.clone(),
        })
        .await?;
    ensure!(
        closed.unsubscribed && closed.subscription_id == subscription_id,
        "failed to detach Timeline subscription"
    );
    drop(sub);

    // The mock receives the completed Bash result, then holds its response
    // until we reopen the stream from the earlier text delta.
    let dir = PathBuf::from(env::var("GATEWAY_EVIDENCE")?);
    let expected_state = if pending.is_some() {
        ActiveTurnState::WaitingForInput
    } else {
        let ready = dir.join("tool-result-ready");
        let mut poll = tokio::time::interval(Duration::from_millis(25));
        while !ready.try_exists()? {
            poll.tick().await;
        }
        ActiveTurnState::Running
    };
    let snapshot = client
        .get_active_turn(SessionActiveTurnRequest {
            session_id: identity.session_id.clone(),
        })
        .await?
        .active_turn
        .context("Turn settled during reconnect")?;
    ensure!(
        snapshot.active_turn.identity == *identity
            && snapshot.active_turn.state == expected_state
            && !snapshot.active_turn.cancellation_requested
            && snapshot.pending_input.as_ref() == pending,
        "reconnect changed the active Turn or its pending input"
    );
    if pending.is_none() {
        ensure!(
            snapshot.last_event_seq > cursor.event_seq,
            "missing tool replay gap"
        );
    }
    let resumed = subscribe(client, identity, Some(cursor.event_id.clone())).await?;
    eprintln!(
        "gateway contract: reconnected {:?} at event {}, snapshot through {}",
        snapshot.active_turn.state, cursor.event_seq, snapshot.last_event_seq
    );
    if let Some(input) = &snapshot.pending_input {
        answer(client, identity, input).await?;
    } else {
        fs::write(dir.join("tool-resubscribed"), [])?;
    }
    Ok(resumed)
}

async fn turn(
    client: &mut impl GatewayClient,
    session: &str,
    prompt: &str,
) -> Result<Vec<SessionHistoryTurn>> {
    let mut request = start_turn_request(session, prompt, None);
    request.user_permission_mode = Some(UserPermissionMode::FullAccess);
    let ack = client.start_turn(request).await?;
    let identity = AgentTurnRef::new(session, ack.turn_id);
    let mut sub = subscribe(client, &identity, None).await?;
    let mut observed = Vec::new();
    let mut reconnected = false;
    let mut live = AgentEventReducer::new(identity.clone());
    let mut text = String::new();
    let terminal = loop {
        let item = sub.stream.recv().await?;
        ensure!(
            item.event.identity() == &identity,
            "stream crossed Turn boundary"
        );
        observed.push(item.clone());
        let Some(event) = item.event.agent_event() else {
            continue;
        };
        live.apply(event.clone())
            .context("invalid live event sequence")?;
        match &event.payload {
            Event::MessageBlockDelta(delta) => {
                if let AgentMessageBlockDeltaContent::Text(part) = &delta.delta {
                    text.push_str(part);
                    if prompt == "tool" && !reconnected && text == "starting tool " {
                        sub = reconnect(client, sub, &item, None).await?;
                        reconnected = true;
                    }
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
                ensure!(
                    prompt == "question" && !reconnected,
                    "unexpected input request"
                );
                sub = reconnect(client, sub, &item, Some(input)).await?;
                reconnected = true;
            }
            payload if payload.is_terminal() => break item,
            _ => {}
        }
    };
    ensure!(
        reconnected == matches!(prompt, "tool" | "question"),
        "missing mid-Turn reconnect"
    );
    if reconnected {
        let closed = sub
            .stream
            .recv_with_termination()
            .await
            .err()
            .context("unexpected event after terminal")?;
        ensure!(
            closed.reason == SubscriptionTerminatedReason::Completed && closed.error.is_none(),
            "unexpected stream termination: {:?}",
            closed.reason
        );
    }
    let turns = history(client, session, &observed).await?;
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
    check_result(prompt, &text, &terminal, settled)?;
    Ok(turns)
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
    let prefix = if prompt == "tool" {
        "starting tool "
    } else {
        ""
    };
    ensure!(
        reply == format!("{prefix}confirmed {prompt}") && reply == text,
        "stream/history reply mismatch"
    );
    Ok(())
}
