//! A prompt outlives its waiter: retain ACKs and routed replies until drained.
use std::collections::BTreeSet;
use tokio::sync::{mpsc, oneshot};

use super::{disconnected, schema, Error, Incoming, NativeSession, Session};
use crate::interaction::{Interaction, PermissionResponder};
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};

pub(crate) enum Submission {
    Accepted,
    AwaitingAck,
}

pub(crate) enum UserEcho {
    Required,
    Optional,
}

pub(crate) enum Event {
    CancellationSent,
    Acknowledged,
    Update(Box<schema::SessionUpdate>),
    Interaction(Box<Interaction>),
    Completed(schema::IdleStateUpdate),
}

// Only the permission subject that constitutes a native tool update is projected.
pub(crate) fn permission_update(interaction: &Interaction) -> Option<schema::SessionUpdate> {
    let Interaction::Permission {
        request,
        responder: PermissionResponder::V2(_),
    } = interaction
    else {
        return None;
    };
    match request.subject.as_ref()? {
        schema::RequestPermissionSubject::ToolCall(subject) => Some(
            schema::SessionUpdate::ToolCallUpdate(subject.tool_call.clone()),
        ),
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct Prompt {
    state: PromptState,
    abandoned: bool,
}

#[derive(Default)]
enum PromptState {
    #[default]
    Idle,
    V1(V1Prompt),
    V2(V2Prompt),
}

#[derive(Default)]
struct V1Prompt {
    outstanding: usize,
    terminal: Option<AgentResult<schema::IdleStateUpdate>>,
}

type Ack = oneshot::Receiver<Result<schema::PromptResponse, Error>>;

enum Receipt {
    Initial(Ack),
    Steering(Ack),
    Accepted { awaiting_echo: Option<ExpectedEcho> },
}

struct ExpectedEcho {
    id: String,
    steering: bool,
}

struct V2Prompt {
    receipt: Receipt,
    terminal: Option<schema::IdleStateUpdate>,
    require_echo: bool,
    echoes: BTreeSet<String>,
}

impl V2Prompt {
    fn echo(&mut self, id: String) {
        if !self.echoes.insert(id.clone()) {
            return;
        }
        match &mut self.receipt {
            Receipt::Steering(_) => self.terminal = None,
            Receipt::Accepted { awaiting_echo } => {
                // Only a steering echo can supersede the previous input's idle.
                if awaiting_echo
                    .take_if(|echo| echo.id == id)
                    .is_some_and(|echo| echo.steering)
                {
                    self.terminal = None;
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn settled() -> TalosError {
    TalosError::new(ErrorCode::Conflict, "ACP Turn has already settled")
}

impl NativeSession {
    pub(crate) fn try_background_update(
        &mut self,
    ) -> AgentResult<Option<Box<schema::SessionUpdate>>> {
        while let Ok(incoming) = self.incoming.try_recv() {
            match incoming {
                Incoming::Update(update) => return Ok(Some(update)),
                Incoming::Interaction(interaction) => {
                    interaction.cancel().map_err(crate::sdk_error)?;
                    return Err(TalosError::new(
                        ErrorCode::ResourceExpired,
                        "ACP resumed an interaction without a live Talos continuation",
                    ));
                }
                Incoming::Overflow | Incoming::V1End(_) => {}
            }
        }
        Ok(None)
    }
}

impl Prompt {
    pub(crate) fn is_idle(&self) -> bool {
        matches!(self.state, PromptState::Idle)
    }

    pub(crate) fn can_receive_input(&self) -> bool {
        match &self.state {
            PromptState::Idle => false,
            PromptState::V1(_) => true,
            PromptState::V2(v2) => {
                v2.terminal.is_none() && matches!(v2.receipt, Receipt::Accepted { .. })
            }
        }
    }

    pub(crate) fn check_steering(&self) -> AgentResult<()> {
        self.can_receive_input().then_some(()).ok_or_else(settled)
    }

    pub(crate) fn submit(
        &mut self,
        session: &Session,
        blocks: Vec<schema::ContentBlock>,
        echo: UserEcho,
    ) -> AgentResult<Submission> {
        use super::SessionBackend;
        if !self.is_idle() {
            self.check_steering()?;
        }
        match (&session.0, &mut self.state) {
            (SessionBackend::V1(session), state @ (PromptState::Idle | PromptState::V1(_))) => {
                session.submit(blocks).map_err(crate::sdk_error)?;
                if let PromptState::V1(v1) = state {
                    v1.outstanding += 1;
                } else {
                    *state = PromptState::V1(V1Prompt {
                        outstanding: 1,
                        terminal: None,
                    });
                }
                self.abandoned = false;
                Ok(Submission::Accepted)
            }
            (SessionBackend::V2(session), state @ (PromptState::Idle | PromptState::V2(_))) => {
                let (tx, ack) = oneshot::channel();
                session
                    .send_prompt_blocks(blocks)
                    .on_receiving_result(async move |result| {
                        let _ = tx.send(result);
                        Ok(())
                    })
                    .map_err(crate::sdk_error)?;
                if let PromptState::V2(v2) = state {
                    v2.receipt = Receipt::Steering(ack);
                } else {
                    *state = PromptState::V2(V2Prompt {
                        receipt: Receipt::Initial(ack),
                        terminal: None,
                        require_echo: matches!(echo, UserEcho::Required),
                        echoes: BTreeSet::new(),
                    });
                }
                self.abandoned = false;
                Ok(Submission::AwaitingAck)
            }
            _ => Err(settled()),
        }
    }

    fn ack(&mut self) -> Option<&mut Ack> {
        match &mut self.state {
            PromptState::V2(V2Prompt {
                receipt: Receipt::Initial(rx) | Receipt::Steering(rx),
                ..
            }) => Some(rx),
            _ => None,
        }
    }

    pub(crate) async fn acknowledge(&mut self) -> AgentResult<()> {
        let Some(ack) = self.ack() else { return Ok(()) };
        let result = ack
            .await
            .map_err(|_| disconnected())
            .and_then(|r| r.map_err(crate::sdk_error));
        self.finish_ack(result)
    }

    fn finish_ack(&mut self, result: AgentResult<schema::PromptResponse>) -> AgentResult<()> {
        let PromptState::V2(v2) = &mut self.state else {
            return Err(settled());
        };
        let steering = matches!(v2.receipt, Receipt::Steering(_));
        match result {
            Ok(response) => {
                let id = response.message_id.to_string();
                let waiting = v2.require_echo && !v2.echoes.contains(&id);
                v2.receipt = Receipt::Accepted {
                    awaiting_echo: waiting.then_some(ExpectedEcho { id, steering }),
                };
                Ok(())
            }
            Err(error) => {
                if steering && v2.terminal.is_none() {
                    v2.receipt = Receipt::Accepted {
                        awaiting_echo: None,
                    };
                } else {
                    self.state = PromptState::Idle;
                }
                Err(error)
            }
        }
    }

    pub(crate) fn abandon(&mut self) {
        self.abandoned = true;
    }

    fn completion(&mut self) -> Option<AgentResult<Event>> {
        let PromptState::V2(v2) = &mut self.state else {
            return None;
        };
        let Receipt::Accepted { awaiting_echo } = &v2.receipt else {
            return None;
        };
        if !self.abandoned && awaiting_echo.is_some() {
            return None;
        }
        let idle = v2.terminal.take()?;
        self.state = PromptState::Idle;
        Some(Ok(Event::Completed(idle)))
    }

    pub(crate) fn try_next(&mut self, native: &mut NativeSession) -> Option<AgentResult<Event>> {
        self.try_next_from(&mut native.incoming)
    }

    fn try_next_from(
        &mut self,
        incoming: &mut mpsc::Receiver<Incoming>,
    ) -> Option<AgentResult<Event>> {
        loop {
            if let Some(event) = self.completion() {
                return Some(event);
            }
            if let Some(rx) = self.ack() {
                use oneshot::error::TryRecvError;
                let result = match rx.try_recv() {
                    Ok(r) => Some(r.map_err(crate::sdk_error)),
                    Err(TryRecvError::Closed) => Some(Err(disconnected())),
                    Err(TryRecvError::Empty) => None,
                };
                if let Some(result) = result {
                    return Some(self.finish_ack(result).map(|()| Event::Acknowledged));
                }
            }
            let item = match incoming.try_recv() {
                Ok(item) => item,
                Err(mpsc::error::TryRecvError::Empty) => return None,
                Err(mpsc::error::TryRecvError::Disconnected) => return Some(Err(disconnected())),
            };
            if let Some(event) = self.advance(item) {
                return Some(event);
            }
        }
    }

    pub(crate) async fn next(&mut self, native: &mut NativeSession) -> AgentResult<Event> {
        self.next_from(&mut native.incoming).await
    }

    async fn next_from(&mut self, incoming: &mut mpsc::Receiver<Incoming>) -> AgentResult<Event> {
        loop {
            if let Some(event) = self.completion() {
                return event;
            }
            let pending = self.ack().is_some();
            let item = tokio::select! {
                biased;
                result = self.acknowledge(), if pending => return result.map(|()| Event::Acknowledged),
                item = incoming.recv() => item.ok_or_else(disconnected)?,
            };
            if let Some(event) = self.advance(item) {
                return event;
            }
        }
    }

    fn advance(&mut self, incoming: Incoming) -> Option<AgentResult<Event>> {
        use schema::{SessionUpdate as U, StateUpdate as S};
        match incoming {
            Incoming::V1End(result) => {
                let PromptState::V1(v1) = &mut self.state else {
                    return None;
                };
                v1.outstanding -= 1;
                v1.record_reply(result.map_err(crate::sdk_error));
                if v1.outstanding != 0 {
                    return None;
                }
                let result = v1.terminal.take().expect("recorded final reply");
                self.state = PromptState::Idle;
                Some(result.map(Event::Completed))
            }
            Incoming::Overflow if self.abandoned => None,
            Incoming::Overflow => Some(Err(TalosError::new(
                ErrorCode::ProviderUnavailable,
                "ACP Session event queue overflow",
            ))),
            Incoming::Interaction(interaction) => {
                if let PromptState::V2(v2) = &mut self.state {
                    v2.terminal = None;
                }
                Some(Ok(Event::Interaction(interaction)))
            }
            Incoming::Update(update) => {
                if let U::StateUpdate(S::Idle(idle)) = *update {
                    if let PromptState::V2(v2) = &mut self.state {
                        v2.terminal = Some(idle);
                    }
                    return self.completion();
                }
                if let PromptState::V2(v2) = &mut self.state {
                    match &*update {
                        U::StateUpdate(S::Running(_) | S::RequiresAction(_))
                        | U::CompactionUpdate(_)
                        | U::CompactionSummaryChunk(_)
                        | U::AgentMessageChunk(_)
                        | U::AgentMessage(_) => v2.terminal = None,
                        U::UserMessage(msg) => v2.echo(msg.message_id.to_string()),
                        U::UserMessageChunk(msg) => v2.echo(msg.message_id.to_string()),
                        _ => {}
                    }
                }
                Some(Ok(Event::Update(update)))
            }
        }
    }
}

impl V1Prompt {
    fn record_reply(&mut self, outcome: AgentResult<schema::IdleStateUpdate>) {
        match (&mut self.terminal, outcome) {
            (None, next) => self.terminal = Some(next),
            (Some(Err(_)), _) => {}
            (Some(Ok(_)), Err(err)) => self.terminal = Some(Err(err)),
            (Some(Ok(prev)), Ok(next)) => {
                let usage = next.usage.or_else(|| prev.usage.take());
                let keep_prev_reason = matches!(
                    prev.stop_reason,
                    Some(schema::StopReason::Error(_) | schema::StopReason::Cancelled)
                ) && matches!(
                    next.stop_reason,
                    None | Some(schema::StopReason::EndTurn | schema::StopReason::Refusal)
                );
                if !keep_prev_reason {
                    prev.stop_reason = next.stop_reason;
                }
                prev.usage = usage;
            }
        }
    }
}

#[cfg(test)]
#[path = "prompt_tests.rs"]
mod tests;
