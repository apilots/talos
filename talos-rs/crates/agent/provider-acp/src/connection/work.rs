use std::time::Duration;

use agent_client_protocol::v2::{schema, ConnectionTo};
use agent_client_protocol::{Agent, Error};
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::AgentWorkKind as Kind;

use super::{Handle, Session, SessionWork};

impl Handle {
    pub(crate) fn require_background_work(&self) -> AgentResult<()> {
        self.v2().map(|_| ())
    }

    pub(crate) async fn cancel_work(
        &self,
        work: &SessionWork,
        session_id: &str,
        kind: Kind,
        id: &str,
    ) -> AgentResult<()> {
        cancel(work, self.v2()?, &session_id.into(), kind, id).await
    }
}

impl Session {
    pub(crate) fn begin_idle_close(
        &self,
        work: &SessionWork,
        since: tokio::time::Instant,
    ) -> AgentResult<Option<tokio::sync::oneshot::Receiver<AgentResult<()>>>> {
        let super::SessionBackend::V2(session) = &self.0 else {
            return Ok(None);
        };
        let request = {
            let work = work.lock().unwrap();
            if work.idle_since != Some(since) || work.has_active() {
                return Ok(None);
            }
            session.close()
        };
        let (done, response) = tokio::sync::oneshot::channel();
        request
            .on_receiving_result(move |result| {
                let _ = done.send(result.map(|_| ()).map_err(crate::sdk_error));
                std::future::ready(Ok(()))
            })
            .map_err(crate::sdk_error)?;
        Ok(Some(response))
    }

    pub(crate) async fn close_with_work(
        &self,
        work: &SessionWork,
        grace: Option<Duration>,
    ) -> Result<(), Error> {
        if let (super::SessionBackend::V2(session), Some(grace)) = (&self.0, grace) {
            stop_terminals(work, session.connection(), session.session_id(), grace).await;
        }
        self.close().await
    }
}

// Shell processes can outlive the adapter's process group. Stop them while
// their native IDs and capabilities are still valid. Session close remains
// authoritative if a command finishes concurrently or rejects cancellation.
async fn stop_terminals(
    work: &SessionWork,
    connection: &ConnectionTo<Agent>,
    session: &schema::SessionId,
    grace: std::time::Duration,
) {
    let ids = work.lock().unwrap().cancellable_terminals();
    for id in ids {
        let _ = cancel(work, connection, session, Kind::Terminal, &id).await;
    }
    let last = work.lock().unwrap().last_terminal_stop();
    if let Some(stop) = last {
        tokio::time::sleep_until(stop + grace).await;
    }
}

async fn cancel(
    work: &SessionWork,
    connection: &ConnectionTo<Agent>,
    session: &schema::SessionId,
    kind: Kind,
    id: &str,
) -> AgentResult<()> {
    // Queue the operation under the same lock as capability updates, then
    // release it before waiting for a response or any cleanup notifications.
    let authorized = || {
        let guard = work.lock().unwrap();
        if !guard.cancellable(kind, id) {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "ACP work does not currently permit cancellation",
            ));
        }
        Ok(guard)
    };
    match kind {
        Kind::Tool => {
            let request = {
                let _guard = authorized()?;
                connection.send_request(schema::CancelToolCallRequest::new(session.clone(), id))
            };
            request.block_task().await.map_err(crate::sdk_error)?;
        }
        Kind::Terminal => {
            let request = {
                let _guard = authorized()?;
                connection.send_request(schema::CancelTerminalRequest::new(session.clone(), id))
            };
            request.block_task().await.map_err(crate::sdk_error)?;
            work.lock().unwrap().terminal_stop_requested(id);
        }
        Kind::Subagent => {
            let _guard = authorized()?;
            if id == session.0.as_ref() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Cannot target the parent Session",
                ));
            }
            connection
                .send_notification(schema::CancelSessionNotification::new(id))
                .map_err(crate::sdk_error)?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "work_tests.rs"]
mod tests;
