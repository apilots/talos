//! A prompt outlives its waiter: retain ACKs and routed replies until drained.
use std::collections::BTreeSet;
use std::future::Future;
use std::task::{Context, Poll, Waker};

use super::{disconnected, schema, Error, Incoming, NativeSession, Session};
use crate::interaction::{Interaction, PermissionResponder};
use talos_agent::{AgentFuture, AgentResult};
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
    outstanding: usize,
    terminal: Option<AgentResult<schema::IdleStateUpdate>>,
    ack: Option<AgentFuture<'static, Result<schema::PromptResponse, Error>>>,
    active: bool,
    require_echo: bool,
    abandoned: bool,
    steering: bool,
    latest: Option<String>,
    echoes: BTreeSet<String>,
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
        self.outstanding == 0 && !self.active && self.ack.is_none() && self.terminal.is_none()
    }

    pub(crate) fn can_receive_input(&self) -> bool {
        self.outstanding > 0 || (self.active && self.ack.is_none())
    }

    pub(crate) fn check_steering(&self) -> AgentResult<()> {
        if !self.can_receive_input() {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "ACP Turn has already settled",
            ));
        }
        Ok(())
    }

    pub(crate) fn submit(
        &mut self,
        session: &Session,
        blocks: Vec<schema::ContentBlock>,
        echo: UserEcho,
    ) -> AgentResult<Submission> {
        let steering = !self.is_idle();
        if !steering {
            *self = Self::default();
        }
        match &session.0 {
            super::SessionBackend::V1(session) => {
                session.submit(blocks).map_err(crate::sdk_error)?;
                self.outstanding += 1;
                Ok(Submission::Accepted)
            }
            super::SessionBackend::V2(session) => {
                self.ack = Some(Box::pin(session.send_prompt_blocks(blocks).block_task()));
                self.require_echo = matches!(echo, UserEcho::Required);
                self.steering = steering;
                Ok(Submission::AwaitingAck)
            }
        }
    }

    pub(crate) async fn acknowledge(&mut self) -> AgentResult<()> {
        let Some(ack) = self.ack.as_mut() else {
            return std::future::pending().await;
        };
        let result = ack.await;
        self.ack = None;
        match result {
            Ok(response) => {
                self.latest = Some(response.message_id.to_string());
                self.active = self.terminal.is_none();
                Ok(())
            }
            Err(error) => {
                // Rejection may be the only terminal signal for a new prompt.
                // A rejected steer can still have the original work to drain.
                self.active = self.steering && self.active;
                self.terminal = None;
                Err(crate::sdk_error(error))
            }
        }
    }

    // Cleanup does not need to correlate a user-visible echo, but must still
    // wait for the actual response and termination of all admitted work.
    pub(crate) fn abandon(&mut self) {
        self.abandoned = true;
        self.require_echo = false;
    }

    pub(crate) fn try_next(&mut self, native: &mut NativeSession) -> Option<AgentResult<Event>> {
        let mut cx = Context::from_waker(Waker::noop());
        // A cooperative yield is not an empty queue. Drain queued barriers even
        // when a burst of discarded updates exhausted this task’s poll budget.
        match std::pin::pin!(tokio::task::unconstrained(self.next(native))).poll(&mut cx) {
            Poll::Ready(event) => Some(event),
            Poll::Pending => None,
        }
    }

    pub(crate) async fn next(&mut self, native: &mut NativeSession) -> AgentResult<Event> {
        self.next_from(&mut native.incoming).await
    }

    async fn next_from(
        &mut self,
        incoming: &mut super::mpsc::Receiver<Incoming>,
    ) -> AgentResult<Event> {
        loop {
            if self.outstanding == 0
                && self.ack.is_none()
                && (!self.require_echo
                    || self
                        .latest
                        .as_ref()
                        .is_some_and(|id| self.echoes.contains(id)))
            {
                if let Some(result) = self.terminal.take() {
                    return result.map(Event::Completed);
                }
            }
            let incoming = tokio::select! {
                biased;
                result = self.acknowledge() => return result.map(|()| Event::Acknowledged),
                incoming = incoming.recv() => incoming.ok_or_else(disconnected)?,
            };
            match incoming {
                Incoming::V1End(result) => {
                    if self.outstanding > 0 {
                        self.outstanding -= 1;
                        self.record_reply(result.map_err(crate::sdk_error));
                    }
                }
                // The abandoned waiter already failed; keep draining to its barrier.
                Incoming::Overflow if self.abandoned => continue,
                Incoming::Overflow => {
                    return Err(TalosError::new(
                        ErrorCode::ProviderUnavailable,
                        "ACP Session event queue overflow",
                    ))
                }
                Incoming::Interaction(interaction) => {
                    self.activity();
                    return Ok(Event::Interaction(interaction));
                }
                Incoming::Update(update) => {
                    use schema::{SessionUpdate as U, StateUpdate as S};
                    match *update {
                        U::StateUpdate(S::Idle(idle)) => {
                            if self.outstanding == 0 && (self.active || self.ack.is_some()) {
                                self.active = false;
                                self.terminal = Some(Ok(idle));
                            }
                            continue;
                        }
                        U::StateUpdate(S::Running(_) | S::RequiresAction(_))
                        | U::CompactionUpdate(_)
                        | U::CompactionSummaryChunk(_)
                        | U::AgentMessageChunk(_)
                        | U::AgentMessage(_) => self.activity(),
                        U::UserMessage(ref msg) => self.echo(msg.message_id.to_string()),
                        U::UserMessageChunk(ref msg) => self.echo(msg.message_id.to_string()),
                        _ => {}
                    }
                    return Ok(Event::Update(update));
                }
            }
        }
    }

    fn activity(&mut self) {
        if self.outstanding == 0 {
            self.active = true;
            self.terminal = None;
        }
    }

    fn echo(&mut self, id: String) {
        // Idle before the steering echo can belong to the previous input.
        if self.steering
            && !self.echoes.contains(&id)
            && (self.ack.is_some() || self.latest.as_ref() == Some(&id))
        {
            self.activity();
        }
        self.echoes.insert(id);
    }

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
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    fn update() -> Incoming {
        Incoming::Update(Box::new(
            serde_json::from_str(r#"{"sessionUpdate":"usage_update","used":1,"size":100}"#)
                .unwrap(),
        ))
    }

    #[tokio::test]
    async fn overflow_preserves_every_admitted_reply() {
        use super::super::routing::{register, reserve_reply, route, Routes};
        let routes = Routes::default();
        let id = schema::SessionId::new("concurrent");
        let (mut rx, _, _guard) = register(&routes, &id, vec![], None).unwrap();
        let first = reserve_reply(&routes, &id).unwrap();
        let second = reserve_reply(&routes, &id).unwrap();
        let mut prompt = Prompt {
            outstanding: 2,
            ..Default::default()
        };
        for _ in 0..rx.max_capacity() {
            route(&routes, &id, update()).await.unwrap();
        }
        assert!(reserve_reply(&routes, &id).is_err());
        for reply in [first, second] {
            let idle = schema::IdleStateUpdate::new();
            reply.send(Incoming::V1End(Box::new(Ok(idle))));
        }
        rx.close();
        while let Ok(Event::Update(_)) = prompt.next_from(&mut rx).await {}
        assert_eq!(prompt.outstanding, 2);
        prompt.abandon();
        assert!(matches!(
            prompt.next_from(&mut rx).await,
            Ok(Event::Completed(_))
        ));
        assert!(prompt.is_idle());
    }

    #[tokio::test]
    async fn only_the_last_reply_closes_steering() {
        let (tx, mut rx) = mpsc::channel(3);
        let mut prompt = Prompt {
            outstanding: 2,
            ..Default::default()
        };
        for reason in [schema::StopReason::Cancelled, schema::StopReason::EndTurn] {
            tx.try_send(Incoming::V1End(Box::new(Ok(schema::IdleStateUpdate::new(
            )
            .stop_reason(reason)))))
                .unwrap();
            if prompt.outstanding == 2 {
                tx.try_send(update()).unwrap();
                assert!(matches!(
                    prompt.next_from(&mut rx).await,
                    Ok(Event::Update(_))
                ));
                prompt.check_steering().unwrap();
            }
        }
        let Ok(Event::Completed(idle)) = prompt.next_from(&mut rx).await else {
            panic!("expected completion")
        };
        assert_eq!(idle.stop_reason, Some(schema::StopReason::Cancelled));
        assert!(prompt.check_steering().is_err());
        assert!(prompt.is_idle());
    }

    #[tokio::test]
    async fn unrelated_updates_do_not_block_steering() {
        let (tx, mut rx) = mpsc::channel(2);
        let mut prompt = Prompt {
            active: true,
            ..Default::default()
        };
        tx.try_send(update()).unwrap();
        tx.try_send(update()).unwrap();
        assert!(matches!(
            prompt.next_from(&mut rx).await,
            Ok(Event::Update(_))
        ));
        prompt.check_steering().unwrap();
    }
}
