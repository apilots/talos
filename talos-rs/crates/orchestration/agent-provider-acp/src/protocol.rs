use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::{v1, v2, AcpAgent, AcpAgentConfig, Agent, Client, Error};
use talos_agent::{AgentOperationControl, AgentResult};
use talos_agent_api::AgentStopReason;
use talos_error::{ErrorCode, TalosError};
use talos_run_control::{RunTask, RunTaskCompletion};
use tokio::sync::{mpsc, oneshot};

use crate::{binding::SessionId, AcpLaunch};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) enum Update {
    V1(Box<v1::schema::SessionNotification>),
    V2(Box<v2::schema::UpdateSessionNotification>),
    V1Done(Result<v1::schema::PromptResponse, Error>),
    V2Accepted(Result<v2::schema::PromptResponse, Error>),
}

#[derive(Clone, Default)]
struct UpdateRoute(Arc<Mutex<Option<mpsc::Sender<Update>>>>);

impl UpdateRoute {
    async fn send(&self, update: Update) -> Result<(), Error> {
        let sender = self.0.lock().expect("ACP update route poisoned").clone();
        if let Some(sender) = sender {
            let _ = sender.send(update).await;
        }
        Ok(())
    }

    fn subscribe(&self) -> mpsc::Receiver<Update> {
        let (tx, rx) = mpsc::channel(256);
        self.0
            .lock()
            .expect("ACP update route poisoned")
            .replace(tx);
        rx
    }
}

enum Connection {
    V1(v1::ConnectionTo<Agent>, v1::schema::SessionId),
    V2(v2::ConnectionTo<Agent>, v2::schema::SessionId),
}

#[derive(Clone)]
struct Startup {
    cwd: PathBuf,
    saved: Option<SessionId>,
    replay: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    ready: Arc<Mutex<Option<oneshot::Sender<Connection>>>>,
    updates: UpdateRoute,
}

impl Startup {
    fn ready(&self, connection: Connection) -> Result<(), Error> {
        self.ready
            .lock()
            .expect("ACP startup poisoned")
            .take()
            .ok_or_else(Error::internal_error)?
            .send(connection)
            .map_err(|_| Error::internal_error())
    }

    async fn v1(self, connection: v1::ConnectionTo<Agent>) -> Result<(), Error> {
        use v1::schema::*;
        let initialize = connection
            .send_request(InitializeRequest::new(ProtocolVersion::V1))
            .block_task()
            .await?;
        let id = match &self.saved {
            None => {
                connection
                    .send_request(NewSessionRequest::new(self.cwd.clone()))
                    .block_task()
                    .await?
                    .session_id
            }
            Some(crate::binding::SessionId::V1(id))
                if initialize.agent_capabilities.load_session =>
            {
                let id = v1::schema::SessionId::new(id.as_str());
                connection
                    .send_request(LoadSessionRequest::new(id.clone(), self.cwd.clone()))
                    .block_task()
                    .await?;
                id
            }
            Some(_) => return Err(agent_client_protocol::Error::method_not_found()),
        };
        self.ready(Connection::V1(connection, id))
    }

    async fn v2(self, connection: v2::ConnectionTo<Agent>) -> Result<(), Error> {
        use v2::schema::*;
        let initialize = connection
            .send_request(InitializeRequest::new(
                ProtocolVersion::V2,
                Implementation::new("talos", env!("CARGO_PKG_VERSION")),
            ))
            .block_task()
            .await?;
        if initialize.capabilities.session.is_none() {
            return Err(agent_client_protocol::Error::invalid_params());
        }
        let id = match &self.saved {
            None => {
                connection
                    .send_request(NewSessionRequest::new(&self.cwd))
                    .block_task()
                    .await?
                    .session_id
            }
            Some(crate::binding::SessionId::V2(id)) => {
                let id = v2::schema::SessionId::new(id.as_str());
                let (signal, replayed) = oneshot::channel();
                *self.replay.lock().expect("ACP replay poisoned") = Some(signal);
                connection
                    .send_request(
                        ResumeSessionRequest::new(id.clone(), &self.cwd)
                            .replay_from(ReplayFrom::Start(ReplayFromStart::new())),
                    )
                    .block_task()
                    .await?;
                replayed
                    .await
                    .map_err(agent_client_protocol::Error::into_internal_error)?;
                id
            }
            Some(_) => return Err(agent_client_protocol::Error::method_not_found()),
        };
        self.ready(Connection::V2(connection, id))
    }

    async fn connect<P: AcpLaunch>(self) -> Result<(), Error> {
        let mut connector = Client.protocol_connector();
        if !matches!(self.saved, Some(SessionId::V2(_))) {
            let source = self.clone();
            connector = connector.with_v1(move || {
                let startup = source.clone();
                let updates = startup.updates.clone();
                Client
                    .v1()
                    .on_receive_notification(
                        async move |update: v1::schema::SessionNotification, _| {
                            updates.send(Update::V1(Box::new(update))).await
                        },
                        agent_client_protocol::on_receive_notification!(),
                    )
                    .on_receive_request(
                        async move |_: v1::schema::RequestPermissionRequest, responder, _| {
                            use v1::schema::*;
                            responder.respond(RequestPermissionResponse::new(
                                RequestPermissionOutcome::Cancelled,
                            ))
                        },
                        agent_client_protocol::on_receive_request!(),
                    )
                    .with_spawned(move |connection| startup.v1(connection))
            });
        }
        if !matches!(self.saved, Some(SessionId::V1(_))) {
            connector = connector.with_v2(move || {
                let startup = self.clone();
                let updates = startup.updates.clone();
                let replay = startup.replay.clone();
                let saved = match &startup.saved {
                    Some(SessionId::V2(id)) => Some(v2::schema::SessionId::new(id.as_str())),
                    _ => None,
                };
                Client
                    .v2()
                    .on_receive_notification(
                        async move |update: v2::schema::UpdateSessionNotification, _| {
                            if matches!(update.update, v2::schema::SessionUpdate::ReplayComplete(_))
                                && saved.as_ref() == Some(&update.session_id)
                            {
                                if let Some(signal) =
                                    replay.lock().expect("ACP replay poisoned").take()
                                {
                                    let _ = signal.send(());
                                }
                            }
                            updates.send(Update::V2(Box::new(update))).await
                        },
                        agent_client_protocol::on_receive_notification!(),
                    )
                    .on_receive_request(
                        async move |_: v2::schema::RequestPermissionRequest, responder, _| {
                            use v2::schema::*;
                            responder.respond(RequestPermissionResponse::new(
                                CancelledPermissionOutcome::new().into(),
                            ))
                        },
                        agent_client_protocol::on_receive_request!(),
                    )
                    .with_spawned(move |connection| startup.v2(connection))
            });
        }
        connector
            .connect_to(|| {
                AcpAgent::new(AcpAgentConfig::new(P::EXECUTABLE).args(P::ARGUMENTS.iter().copied()))
            })
            .await
    }
}

/// Single owner of the negotiated session and its stdio driver.
pub(crate) struct Peer {
    connection: Connection,
    updates: UpdateRoute,
    shutdown: Option<oneshot::Sender<()>>,
    task: RunTask<Result<(), Error>>,
}

impl Peer {
    pub(crate) async fn start<P: AcpLaunch>(
        cwd: PathBuf,
        saved: Option<SessionId>,
        control: &AgentOperationControl,
    ) -> AgentResult<Self> {
        let (ready, connected) = oneshot::channel();
        let (shutdown, closed) = oneshot::channel();
        let updates = UpdateRoute::default();
        let startup = Startup {
            cwd,
            saved,
            replay: Default::default(),
            ready: Arc::new(Mutex::new(Some(ready))),
            updates: updates.clone(),
        };
        let mut task = control
            .tasks()
            .spawn(move |cancellation| async move {
                let result = tokio::select! {
                    result = startup.connect::<P>() => result,
                    _ = closed => Ok(()),
                    _ = cancellation.requested() => Ok(()),
                };
                RunTaskCompletion::Confirmed(result)
            })
            .map_err(|error| {
                TalosError::internal("Could not register ACP session task")
                    .context(format!("{error:?}"))
            })?;
        let connection = tokio::select! {
            result = &mut task => {
                return Err(task_error(result, "Could not start the external Agent session"));
            }
            result = tokio::time::timeout(STARTUP_TIMEOUT, connected) => match result {
                Ok(Ok(connection)) => connection,
                Ok(Err(_)) => return Err(task_error(task.await, "Could not start the external Agent session")),
                Err(_) => return Err(TalosError::new(ErrorCode::Timeout, "External Agent startup timed out")),
            },
        };
        Ok(Self {
            connection,
            updates,
            shutdown: Some(shutdown),
            task,
        })
    }

    pub(crate) fn prompt(
        &self,
        contents: Vec<String>,
        turn_id: &str,
    ) -> AgentResult<mpsc::Receiver<Update>> {
        let updates = self.updates.subscribe();
        let route = self.updates.clone();
        match &self.connection {
            Connection::V1(connection, id) => {
                let prompt = contents.into_iter().map(Into::into).collect();
                connection
                    .send_request(v1::schema::PromptRequest::new(id.clone(), prompt))
                    .on_receiving_result(move |result| async move {
                        route.send(Update::V1Done(result)).await
                    })
            }
            Connection::V2(connection, id) => {
                let key = v2::schema::IdempotencyKey::new(turn_id).map_err(|error| {
                    TalosError::internal_with_source("Invalid ACP prompt identity", error)
                })?;
                let prompt = contents.into_iter().map(Into::into).collect();
                connection
                    .send_request(
                        v2::schema::PromptRequest::new(id.clone(), prompt).idempotency_key(key),
                    )
                    .on_receiving_result(move |result| async move {
                        route.send(Update::V2Accepted(result)).await
                    })
            }
        }
        .map_err(protocol_error)?;
        Ok(updates)
    }

    pub(crate) fn session_id(&self) -> SessionId {
        match &self.connection {
            Connection::V1(_, id) => SessionId::V1(id.0.to_string()),
            Connection::V2(_, id) => SessionId::V2(id.0.to_string()),
        }
    }

    pub(crate) fn is_v1_session(&self, id: &v1::schema::SessionId) -> bool {
        matches!(&self.connection, Connection::V1(_, session) if session == id)
    }

    pub(crate) fn is_v2_session(&self, id: &v2::schema::SessionId) -> bool {
        matches!(&self.connection, Connection::V2(_, session) if session == id)
    }

    pub(crate) fn cancel(&self) -> AgentResult<()> {
        match &self.connection {
            Connection::V1(connection, id) => {
                connection.send_notification(v1::schema::CancelNotification::new(id.clone()))
            }
            Connection::V2(connection, id) => {
                connection.send_notification(v2::schema::CancelSessionNotification::new(id.clone()))
            }
        }
        .map_err(protocol_error)
    }

    pub(crate) async fn ended(&self) {
        match &self.connection {
            Connection::V1(connection, _) => {
                connection.terminated().await;
            }
            Connection::V2(connection, _) => {
                connection.terminated().await;
            }
        }
    }

    pub(crate) async fn close(mut self) -> AgentResult<()> {
        let close = if let Connection::V2(connection, id) = &self.connection {
            tokio::time::timeout(
                CLOSE_TIMEOUT,
                connection
                    .send_request(v2::schema::CloseSessionRequest::new(id.clone()))
                    .block_task(),
            )
            .await
            .map_err(|_| {
                TalosError::new(ErrorCode::Timeout, "External Agent session close timed out")
            })
            .and_then(|result| result.map(|_| ()).map_err(protocol_error))
        } else {
            Ok(())
        };
        drop(self.shutdown.take());
        self.task
            .await
            .map_err(|error| {
                TalosError::internal_with_source("External Agent task stopped", error)
            })?
            .map_err(protocol_error)?;
        close
    }
}

fn task_error(
    result: Result<Result<(), Error>, tokio::task::JoinError>,
    message: &'static str,
) -> TalosError {
    match result {
        Ok(Ok(())) => TalosError::new(ErrorCode::ProviderUnavailable, message),
        Ok(Err(error)) => protocol_error(error).context(message),
        Err(error) => TalosError::internal_with_source(message, error),
    }
}

pub(crate) fn protocol_error(error: Error) -> TalosError {
    if error.code == agent_client_protocol::ErrorCode::METHOD_NOT_FOUND {
        return TalosError::from_source(
            ErrorCode::ProviderUnavailable,
            "The external Agent does not support this session operation",
            error,
        );
    }
    if error.code == agent_client_protocol::ErrorCode::AUTH_REQUIRED {
        return TalosError::from_source(
            ErrorCode::Unauthenticated,
            "Sign in to the external Agent using its vendor CLI on this Computer",
            error,
        );
    }
    TalosError::from_source(
        ErrorCode::ProviderUnavailable,
        "External Agent protocol operation failed",
        error,
    )
}

pub(crate) fn v1_stop(reason: v1::schema::StopReason) -> AgentResult<AgentStopReason> {
    use v1::schema::StopReason::*;
    match reason {
        EndTurn => Ok(AgentStopReason::EndTurn),
        MaxTokens | MaxTurnRequests => Ok(AgentStopReason::OutputLimit),
        Refusal => Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "The external Agent declined the prompt",
        )),
        Cancelled => Err(super::cancelled()),
        _ => Err(TalosError::new(
            ErrorCode::ProviderUnavailable,
            "External Agent returned an unsupported stop reason",
        )),
    }
}

pub(crate) fn v2_stop(reason: v2::schema::StopReason) -> AgentResult<AgentStopReason> {
    use v2::schema::StopReason::*;
    match reason {
        EndTurn => Ok(AgentStopReason::EndTurn),
        MaxTokens | MaxTurnRequests => Ok(AgentStopReason::OutputLimit),
        Refusal => Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "The external Agent declined the prompt",
        )),
        Cancelled => Err(super::cancelled()),
        Error(_) => Err(TalosError::new(
            ErrorCode::ProviderUnavailable,
            "External Agent failed to complete the prompt",
        )),
        _ => Err(TalosError::new(
            ErrorCode::ProviderUnavailable,
            "External Agent returned an unsupported stop reason",
        )),
    }
}
