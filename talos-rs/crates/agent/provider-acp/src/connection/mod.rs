mod account;
pub(crate) mod configuration;
mod handle;
pub(crate) mod prompt;
mod routing;
mod v1;
mod v2;
#[cfg(windows)]
mod windows;
mod work;

use std::sync::Arc;

#[cfg(windows)]
use self::windows::AcpAgent;
use agent_client_protocol::v2::{schema, ActiveSession, ConnectionTo};
#[cfg(not(windows))]
use agent_client_protocol::AcpAgent;
use agent_client_protocol::{AcpAgentConfig, Agent, Client, Error};
use talos_agent::{AgentOperationControl, AgentResult};
use talos_error::{ErrorCode, TalosError};
use talos_run_control::{RunTask, RunTaskCompletion};
use tokio::sync::{mpsc, oneshot};

use crate::interaction::Interaction;

pub(crate) use account::Authentication;
pub(crate) use routing::SessionWork;
use routing::{register, route, Routes};
use routing::{RouteGuard, SessionConfigOptions};
pub(crate) use v1::shared;
use v2::V2Client;

enum Incoming {
    Update(Box<schema::SessionUpdate>),
    V1End(Box<Result<schema::IdleStateUpdate, Error>>),
    Interaction(Box<Interaction>),
    Overflow,
}

/// A command-only shared SDK connection. Session event queues are native routes,
/// not a second Talos Agent or execution index.
#[derive(Clone)]
pub(crate) struct Handle {
    peer: Peer,
    auth_update: account::AuthUpdates,
    routes: Routes,
}

#[derive(Clone)]
enum Peer {
    V2(ConnectionTo<Agent>, Arc<schema::InitializeResponse>),
    V1(v1::Peer),
}

#[derive(Clone)]
pub(crate) struct Session(SessionBackend);

#[derive(Clone)]
enum SessionBackend {
    V2(ActiveSession<Agent>),
    V1(v1::Session),
}

impl Session {
    fn v1(session: v1::Session) -> Self {
        Self(SessionBackend::V1(session))
    }
    fn v2(session: ActiveSession<Agent>) -> Self {
        Self(SessionBackend::V2(session))
    }

    pub(crate) fn session_id(&self) -> &schema::SessionId {
        match &self.0 {
            SessionBackend::V2(session) => session.session_id(),
            SessionBackend::V1(session) => &session.id,
        }
    }

    pub(crate) async fn close(&self) -> Result<(), Error> {
        match &self.0 {
            SessionBackend::V2(session) => session.close().block_task().await.map(|_| ()),
            SessionBackend::V1(session) => session.close().await,
        }
    }

    pub(crate) fn close_detached(&self) {
        match &self.0 {
            SessionBackend::V2(session) => session.close().detach(),
            SessionBackend::V1(session) => {
                if let Some(request) = session.close_request() {
                    request.detach();
                }
            }
        }
    }

    pub(crate) fn cancel_active_work(&self) -> Result<(), Error> {
        match &self.0 {
            SessionBackend::V2(session) => session.cancel_active_work(),
            SessionBackend::V1(session) => session.cancel(),
        }
    }
}

pub(crate) struct NativeSession {
    pub(crate) session: Session,
    incoming: mpsc::Receiver<Incoming>,
    pub(crate) config_options: SessionConfigOptions,
    pub(crate) available_commands: Vec<schema::AvailableCommand>,
    pub(crate) initial_usage: Option<schema::UsageUpdate>,
    _route: RouteGuard,
}

impl NativeSession {
    pub(crate) fn disconnected(&self) -> bool {
        self.incoming.is_closed()
    }
}

#[cfg(test)]
impl Handle {
    pub(crate) async fn inject_overflow(&self, id: &schema::SessionId) {
        route(&self.routes, id, Incoming::Overflow).await.unwrap();
    }
}

enum StopMode {
    Force,
    Drain(tokio::sync::OwnedSemaphorePermit),
}

pub(crate) struct Connection {
    unattached_since: Option<tokio::time::Instant>,
    handle: Handle,
    stop: oneshot::Sender<StopMode>,
    session_cancel: Option<oneshot::Sender<talos_run_control::Cancellation>>,
    client: mpsc::Receiver<Peer>,
    driver: RunTask<Result<(), Error>>,
}

#[derive(Clone)]
struct ClientSetup {
    routes: Routes,
    ready: mpsc::Sender<Peer>,
    v1_concurrent_prompt: bool,
}

impl Connection {
    pub(crate) async fn start(
        launch: AcpAgentConfig,
        allow_v1: bool,
        v1_concurrent_prompt: bool,
        control: AgentOperationControl,
        shutdown: tokio::sync::watch::Receiver<()>,
    ) -> AgentResult<Self> {
        Self::start_inner(
            launch,
            allow_v1,
            v1_concurrent_prompt,
            control.tasks(),
            control.cancellation(),
            Some(shutdown),
        )
        .await
    }

    #[cfg(test)]
    pub(crate) async fn start_for_test(
        launch: AcpAgentConfig,
        allow_v1: bool,
        v1_concurrent_prompt: bool,
        control: &talos_run_control::ActiveRunControl,
    ) -> AgentResult<Self> {
        Self::start_inner(
            launch,
            allow_v1,
            v1_concurrent_prompt,
            control.tasks(),
            control.cancellation(),
            None,
        )
        .await
    }

    async fn start_inner(
        launch: AcpAgentConfig,
        allow_v1: bool,
        v1_concurrent_prompt: bool,
        tasks: talos_run_control::RunTaskGroup,
        cancellation: talos_run_control::Cancellation,
        mut shutdown: Option<tokio::sync::watch::Receiver<()>>,
    ) -> AgentResult<Self> {
        let launch = resolve_launch(launch);
        let (ready_tx, mut ready) = mpsc::channel(1);
        let (stop, mut stop_rx) = oneshot::channel::<StopMode>();
        let (session_cancel_tx, mut session_cancel_rx) =
            oneshot::channel::<talos_run_control::Cancellation>();
        let routes = Routes::default();
        let client = ClientSetup {
            routes: routes.clone(),
            ready: ready_tx,
            v1_concurrent_prompt,
        };
        let auth_update = tokio::sync::watch::channel(None).0;
        let updates = auth_update.clone();
        let driver_routes = routes.clone();
        let mut driver = tasks
            .spawn(move |cancellation| async move {
                let v2 = client.clone();
                let mut connector = Client
                    .protocol_connector()
                    .with_v2(move || V2Client(v2.clone(), updates.clone()));
                if allow_v1 {
                    connector = connector.with_v1(move || v1::Client(client.clone()));
                }
                let mut drain_permit = None;
                let mut session_cancel: Option<talos_run_control::Cancellation> = None;
                let mut session_cancel_open = true;
                let result = {
                    let connect = connector.connect_to(move || AcpAgent::new(launch.clone()));
                    tokio::pin!(connect);
                    let result = loop {
                        tokio::select! {
                            result = &mut connect => break result,
                            _ = cancellation.requested() => break Ok(()),
                            _ = async {
                                match session_cancel.as_ref() {
                                    Some(cancel) => cancel.requested().await,
                                    None => std::future::pending::<()>().await,
                                }
                            } => break Ok(()),
                            bound = &mut session_cancel_rx, if session_cancel_open => {
                                session_cancel_open = false;
                                if let Ok(cancel) = bound {
                                    session_cancel = Some(cancel);
                                }
                            }
                            _ = async {
                                match shutdown.as_mut() {
                                    Some(rx) => {
                                        let _ = rx.changed().await;
                                    }
                                    None => std::future::pending::<()>().await,
                                }
                            } => break Ok(()),
                            // A dropped sender (forced Drop on caller cancellation) or Force
                            // exits immediately and drops the transport. Drain transfers a
                            // bounded permit so graceful stdin-close drain continues here.
                            signal = &mut stop_rx, if drain_permit.is_none() => match signal {
                                Ok(StopMode::Drain(permit)) => drain_permit = Some(permit),
                                Ok(StopMode::Force) | Err(_) => break Ok(()),
                            },
                        }
                    };
                    if drain_permit.is_none() {
                        // Close before try_recv so a concurrent detach_shutdown either
                        // lands here or observes send Err and awaits the driver itself.
                        stop_rx.close();
                        if let Ok(StopMode::Drain(permit)) = stop_rx.try_recv() {
                            drain_permit = Some(permit);
                        }
                    }
                    result
                };
                // Transport has dropped (terminating any process group or Job)
                // before reporting cleanup errors, releasing the drain permit,
                // and finally dropping the shutdown watch receiver.
                driver_routes.lock().unwrap().clear();
                let result = match (drain_permit.is_some(), result) {
                    (true, Err(error)) => {
                        talos_logging::report_error(&crate::sdk_error(error));
                        Ok(())
                    }
                    (_, result) => result,
                };
                drop(drain_permit);
                drop(shutdown);
                RunTaskCompletion::Confirmed(result)
            })
            .map_err(|error| {
                TalosError::new(
                    ErrorCode::ProviderUnavailable,
                    format!("Cannot register ACP connection task: {error:?}"),
                )
            })?;

        tokio::select! {
            result = ready.recv() => match result {
                Some(peer) => Ok(Self {
                    unattached_since: Some(tokio::time::Instant::now()),
                    handle: Handle { peer, routes, auth_update },
                    stop,
                    session_cancel: Some(session_cancel_tx),
                    client: ready,
                    driver,
                }),
                None => {
                    let _ = stop.send(StopMode::Force);
                    driver_result(driver.await)?;
                    Err(TalosError::new(ErrorCode::ProviderUnavailable, "ACP connection ended before initialization"))
                }
            },
            result = &mut driver => {
                driver_result(result)?;
                Err(TalosError::new(ErrorCode::ProviderUnavailable, "ACP connection ended before initialization"))
            },
            _ = cancellation.requested() => {
                let _ = stop.send(StopMode::Force);
                driver_result(driver.await)?;
                Err(crate::cancelled())
            }
        }
    }

    // A replay route can outlive its reader until setup and close both finish.
    pub(crate) fn unattached_since(&mut self) -> Option<tokio::time::Instant> {
        if !self.handle.routes.lock().unwrap().is_empty() || self.handle.disconnected() {
            self.unattached_since = None;
            return None;
        }
        Some(
            *self
                .unattached_since
                .get_or_insert_with(tokio::time::Instant::now),
        )
    }

    pub(crate) fn handle(&self) -> Option<Handle> {
        (!self.stop.is_closed() && !self.handle.disconnected()).then(|| self.handle.clone())
    }

    /// Link an adopted prewarmed connection to its owning Session's cancellation
    /// signal while keeping Provider supervision and shutdown ownership intact.
    pub(crate) fn bind_session_cancellation(
        &mut self,
        cancellation: talos_run_control::Cancellation,
    ) {
        if let Some(tx) = self.session_cancel.take() {
            let _ = tx.send(cancellation);
        }
    }

    pub(crate) async fn shutdown(mut self) -> AgentResult<()> {
        self.client.close();
        driver_result(self.driver.await)
    }

    /// Start graceful drain inside the existing `RunTaskGroup` driver when a
    /// bounded permit is available, falling back to inline shutdown on saturation.
    /// Dropping `Connection` without calling shutdown/detach closes `stop` and
    /// forces immediate transport teardown.
    pub(crate) async fn detach_shutdown(
        mut self,
        permit: Option<tokio::sync::OwnedSemaphorePermit>,
    ) -> AgentResult<()> {
        let Some(permit) = permit else {
            return self.shutdown().await;
        };
        let sent = self.stop.send(StopMode::Drain(permit));
        self.client.close();
        if sent.is_err() {
            return driver_result(self.driver.await);
        }
        Ok(())
    }
}

fn driver_result(result: Result<Result<(), Error>, tokio::task::JoinError>) -> AgentResult<()> {
    result
        .map_err(|error| {
            TalosError::from_source(
                ErrorCode::ProviderUnavailable,
                "ACP connection task stopped",
                error,
            )
        })?
        .map_err(crate::sdk_error)?;
    Ok(())
}

pub(crate) fn disconnected() -> TalosError {
    TalosError::new(
        ErrorCode::ProviderUnavailable,
        "ACP connection ended while the operation was active",
    )
}

async fn serve_peer<T>(
    ready: mpsc::Sender<Peer>,
    peer: Peer,
    terminated: impl std::future::Future<Output = T>,
) -> Result<(), Error> {
    ready
        .send(peer)
        .await
        .map_err(|_| Error::internal_error().data("ACP startup stopped"))?;
    // Return from the client so the SDK can close stdin and drain the
    // adapter. Dropping the connector kills its process group immediately.
    tokio::select! {
        _ = terminated => {},
        _ = ready.closed() => {},
    }
    Ok(())
}

pub(crate) async fn await_ready<T>(ready: oneshot::Receiver<Result<T, Error>>) -> AgentResult<T> {
    ready
        .await
        .map_err(|_| disconnected())?
        .map_err(crate::sdk_error)
}

// The SDK passes the command directly to std::process::Command. Resolve Windows
// shims at launch time so adapters can be installed after runtime startup.
fn resolve_launch(launch: AcpAgentConfig) -> AcpAgentConfig {
    let env = launch.environment();
    if !cfg!(windows) {
        return launch;
    }
    let Some(command) = talos_fs::find_executable_in_env(launch.command(), env) else {
        return launch;
    };
    AcpAgentConfig::new(command)
        .args(launch.arguments())
        .envs(env)
}
