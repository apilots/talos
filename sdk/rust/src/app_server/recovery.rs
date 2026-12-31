//! Recovery for session-scoped remote clients.

use std::collections::HashSet;
use std::error::Error;

use futures_util::{stream::BoxStream, StreamExt};
use talos_agent_api::TimelineSubscriptionMessage as Message;
use talos_app_protocol::events::{
    SubscriptionTerminatedEvent, SubscriptionTerminatedReason as Reason,
};

use crate::{
    AppServerClient, ErrorCode, GatewayClient, RecoverTimelineRequest, SessionActiveTurnRequest,
    SessionActiveTurnResponse, SessionHistoryRequest, SessionHistoryResponse, SessionHistorySort,
    StartTurnRequest, StartTurnResponse, SubscribeTimelineRequest, TalosError, TalosResult,
    TimelineEvent,
};

/// An active turn observed after a lost reply is only a candidate. It cannot
/// prove that this request was accepted. Preserve both errors if the lookup fails.
#[derive(Debug)]
pub enum StartTurnOutcome {
    Acknowledged(StartTurnResponse),
    Uncertain {
        cause: TalosError,
        observation: Box<TalosResult<SessionActiveTurnResponse>>,
    },
}

fn lost_http_reply(cause: &TalosError) -> bool {
    cause
        .source()
        .and_then(|err| err.downcast_ref::<reqwest::Error>())
        .is_some_and(|err| {
            !err.is_connect()
                && (err.is_request() || err.is_timeout() || err.is_body() || err.is_decode())
        })
}

impl AppServerClient {
    /// Submit once. On a lost HTTP reply, read the same session without resending the write.
    pub async fn start_turn_with_reconciliation(
        &mut self,
        request: StartTurnRequest,
    ) -> TalosResult<StartTurnOutcome> {
        let session_id = request.session_id.clone();
        match self.start_turn(request).await {
            Ok(response) => Ok(StartTurnOutcome::Acknowledged(response)),
            Err(cause) if lost_http_reply(&cause) => {
                let observation = self
                    .get_active_turn(SessionActiveTurnRequest { session_id })
                    .await;
                Ok(StartTurnOutcome::Uncertain {
                    cause,
                    observation: Box::new(observation),
                })
            }
            Err(err) => Err(err),
        }
    }

    /// Read the newest history page and follow durable events after its stable boundary.
    /// The recovery budget applies across the subscription's lifetime. Dropping the
    /// subscription closes its HTTP stream. Use the raw stream for volatile notifications.
    pub async fn open_resumable_timeline(
        &mut self,
        session_id: String,
        max_recoveries: usize,
    ) -> TalosResult<(SessionHistoryResponse, ResumableTimeline<'_>)> {
        self.remote_http()?;
        let history = self
            .get_session_history(SessionHistoryRequest {
                passive: false,
                sort: Some(SessionHistorySort::Desc),
                session_id: session_id.clone(),
                cursor: None,
                limit: None,
            })
            .await?;
        let boundary = history
            .last_stable_event_id
            .clone()
            .and_then(|id| talos_types::TimelineEventId::from(id).event_seq().ok());
        let last_seq = boundary.max(
            history
                .data
                .iter()
                .map(|turn| turn.completed_event_seq)
                .max(),
        );
        let request = SubscribeTimelineRequest {
            session_id,
            since_event_id: history.last_stable_event_id.clone(),
            turn_id: None,
            replay_limit: None,
            close_when_idle: Some(false),
            close_on_terminal: None,
        };
        let (_, messages) = self.open_remote_timeline_messages(request.clone()).await?;
        Ok((
            history,
            ResumableTimeline {
                client: self,
                request,
                remaining: max_recoveries,
                last_seq,
                cursors: HashSet::new(),
                stage: Stage::Live(messages.boxed()),
                replay: Vec::new().into_iter(),
            },
        ))
    }
}

enum Stage {
    Live(BoxStream<'static, Message>),
    Recover(Option<String>),
    Reopen(Option<String>),
    Ended,
}

pub struct ResumableTimeline<'a> {
    client: &'a mut AppServerClient,
    request: SubscribeTimelineRequest,
    remaining: usize,
    last_seq: Option<i64>,
    cursors: HashSet<String>,
    stage: Stage,
    replay: std::vec::IntoIter<TimelineEvent>,
}

impl ResumableTimeline<'_> {
    /// Return each committed event once, including overlapping replay pages.
    /// Session event sequences are ordered, so deduplication needs constant space.
    pub async fn recv(&mut self) -> TalosResult<Option<TimelineEvent>> {
        loop {
            if let Some(event) = self.replay.next() {
                if self.advance(&event) {
                    return Ok(Some(event));
                }
                continue;
            }
            match &mut self.stage {
                Stage::Ended => return Ok(None),
                Stage::Reopen(high_water_mark) => {
                    if let Some(id) = high_water_mark.take() {
                        self.request.since_event_id = Some(id);
                    }
                    let (_, messages) = self
                        .client
                        .open_remote_timeline_messages(self.request.clone())
                        .await?;
                    self.stage = Stage::Live(messages.boxed());
                }
                Stage::Recover(cursor) => {
                    let after = cursor.clone();
                    self.recover_page(after).await?;
                }
                Stage::Live(messages) => match messages.next().await {
                    Some(Message::Event(event)) => {
                        if self.advance(&event) {
                            return Ok(Some(*event));
                        }
                    }
                    Some(Message::Closed(end)) => self.terminate(*end)?,
                    Some(
                        Message::ActiveTurnChanged(_)
                        | Message::MessageQueueChanged(_)
                        | Message::AutomationChanged(_),
                    ) => continue,
                    None => return Ok(None),
                },
            }
        }
    }

    fn advance(&mut self, event: &TimelineEvent) -> bool {
        if self.last_seq.is_some_and(|seq| event.event_seq <= seq)
            || self.request.since_event_id.as_ref() == Some(&event.event_id)
        {
            return false;
        }
        self.last_seq = Some(event.event_seq);
        self.request.since_event_id = Some(event.event_id.clone());
        true
    }

    fn terminate(&mut self, end: SubscriptionTerminatedEvent) -> TalosResult<()> {
        self.stage = Stage::Ended;
        match end.reason {
            Reason::Completed | Reason::SessionDeleted if end.error.is_none() => Ok(()),
            Reason::Interrupted | Reason::Lagged | Reason::SlowConsumer
                if self.remaining > 0
                    && end
                        .error
                        .as_ref()
                        .is_none_or(|err| err.code == ErrorCode::ServiceUnavailable) =>
            {
                self.remaining -= 1;
                self.cursors.extend(self.request.since_event_id.clone());
                self.stage = Stage::Recover(self.request.since_event_id.clone());
                Ok(())
            }
            _ => Err(end
                .error
                .map(TalosError::from)
                .unwrap_or_else(|| TalosError::new(ErrorCode::ServiceUnavailable, end.message))),
        }
    }

    async fn recover_page(&mut self, after_event_id: Option<String>) -> TalosResult<()> {
        let page = self
            .client
            .recover_timeline(RecoverTimelineRequest {
                session_id: self.request.session_id.clone(),
                after_event_id,
                replay_limit: self.request.replay_limit,
            })
            .await?
            .replay;
        if let Some(next) = page.next_cursor {
            if next.trim().is_empty() || !self.cursors.insert(next.clone()) {
                self.stage = Stage::Ended;
                return Err(TalosError::internal(
                    "Timeline recovery cursor did not advance.",
                ));
            }
            self.stage = Stage::Recover(Some(next));
        } else {
            self.cursors.clear();
            self.stage = Stage::Reopen(page.high_water_mark_event_id);
        }
        self.replay = page.events.into_iter();
        Ok(())
    }
}
