mod handle;
mod routing;
mod v2;

use std::sync::Arc;

use agent_client_protocol::v2::{schema, ActiveSession, ConnectionTo};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, Client, Error};
use talos_agent::{AgentOperationControl, AgentResult};
use talos_error::{ErrorCode, TalosError};
use talos_run_control::{RunTask, RunTaskCompletion};
use tokio::sync::{mpsc, oneshot};

use crate::interaction::Interaction;

pub(crate) use routing::{register, route, Routes, SessionWork};
use routing::{RouteGuard, SessionConfigOptions};
use v2::V2Client;

pub(crate) enum Incoming {
    Update(Box<schema::SessionUpdate>),
    V1End(Box<Result<schema::IdleStateUpdate, Error>>),
    Interaction(Box<Interaction>),
    Overflow,
}

/// A command-only shared SDK connection. Session event queues are native routes,
/// not a second Talos Agent or execution index.
#[derive(Clone)]
pub(crate) struct Handle {
    pub(crate) peer: Peer,
    pub(super) routes: Routes,
}

#[derive(Clone)]
pub(crate) enum Peer {
    V2(ConnectionTo<Agent>, Arc<schema::InitializeResponse>),
    V1(crate::v1::Peer),
}

#[derive(Clone)]
pub(crate) enum Session {
    V2(ActiveSession<Agent>),
    V1(crate::v1::Session),
}

impl Session {
    pub(crate) fn session_id(&self) -> &schema::SessionId {
        match self {
            Self::V2(session) => session.session_id(),
            Self::V1(session) => &session.id,
        }
    }

    pub(crate) async fn close(&self) -> Result<(), Error> {
        match self {
            Self::V2(session) => session.close().block_task().await.map(|_| ()),
            Self::V1(session) => session.close().await,
        }
    }

    pub(crate) fn close_detached(&self) {
        match self {
            Self::V2(session) => session.close().detach(),
            Self::V1(session) => {
                if let Some(request) = session.close_request() {
                    request.detach();
                }
            }
        }
    }

    pub(crate) async fn set_config_option(
        &self,
        request: schema::SetSessionConfigOptionRequest,
    ) -> Result<Vec<schema::SessionConfigOption>, Error> {
        match self {
            Self::V2(session) => session
                .connection()
                .send_request_to(Agent, request)
                .block_task()
                .await
                .map(|response| response.config_options),
            Self::V1(session) => session.set_option(request).await,
        }
    }

    pub(crate) fn cancel_active_work(&self) -> Result<(), Error> {
        match self {
            Self::V2(session) => session.cancel_active_work(),
            Self::V1(session) => session.cancel(),
        }
    }
}

pub(crate) struct NativeSession {
    pub(crate) session: Session,
    pub(crate) incoming: mpsc::Receiver<Incoming>,
    pub(crate) config_options: SessionConfigOptions,
    pub(crate) available_commands: Vec<schema::AvailableCommand>,
    pub(crate) initial_usage: Option<schema::UsageUpdate>,
    pub(crate) _route: RouteGuard,
}

pub(crate) struct Connection {
    handle: Handle,
    stop: oneshot::Sender<()>,
    client: mpsc::Receiver<Peer>,
    driver: RunTask<Result<(), Error>>,
}

#[derive(Clone)]
pub(crate) struct ClientSetup {
    pub(crate) routes: Routes,
    pub(crate) ready: mpsc::Sender<Peer>,
    pub(crate) v1_concurrent_prompt: bool,
}

impl Connection {
    pub(crate) async fn start(
        launch: AcpAgentConfig,
        allow_v1: bool,
        v1_concurrent_prompt: bool,
        control: AgentOperationControl,
    ) -> AgentResult<Self> {
        Self::start_inner(
            launch,
            allow_v1,
            v1_concurrent_prompt,
            control.tasks(),
            control.cancellation(),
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
        )
        .await
    }

    async fn start_inner(
        launch: AcpAgentConfig,
        allow_v1: bool,
        v1_concurrent_prompt: bool,
        tasks: talos_run_control::RunTaskGroup,
        cancellation: talos_run_control::Cancellation,
    ) -> AgentResult<Self> {
        let launch = resolve_launch(launch);
        let (ready_tx, mut ready) = mpsc::channel(1);
        let (stop, stop_rx) = oneshot::channel();
        let routes = Routes::default();
        let client = ClientSetup {
            routes: routes.clone(),
            ready: ready_tx,
            v1_concurrent_prompt,
        };
        let driver_routes = routes.clone();
        let mut driver = tasks
            .spawn(move |cancellation| async move {
                let v2 = client.clone();
                let mut connector = Client
                    .protocol_connector()
                    .with_v2(move || V2Client(v2.clone()));
                if allow_v1 {
                    connector = connector.with_v1(move || crate::v1::Client(client.clone()));
                }
                let result = tokio::select! {
                    result = connector.connect_to(move || AcpAgent::new(launch.clone())) => result,
                    _ = cancellation.requested() => Ok(()),
                    _ = stop_rx => Ok(()),
                };
                driver_routes.lock().unwrap().clear();
                // The SDK owns process shutdown and process-group cleanup.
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
                    handle: Handle { peer, routes },
                    stop,
                    client: ready,
                    driver,
                }),
                None => {
                    let _ = stop.send(());
                    driver_result(driver.await)?;
                    Err(TalosError::new(ErrorCode::ProviderUnavailable, "ACP connection ended before initialization"))
                }
            },
            result = &mut driver => {
                driver_result(result)?;
                Err(TalosError::new(ErrorCode::ProviderUnavailable, "ACP connection ended before initialization"))
            },
            _ = cancellation.requested() => {
                let _ = stop.send(());
                driver_result(driver.await)?;
                Err(crate::cancelled())
            }
        }
    }

    pub(crate) fn handle(&self) -> Option<Handle> {
        (!self.stop.is_closed() && !self.handle.disconnected()).then(|| self.handle.clone())
    }

    pub(crate) async fn shutdown(mut self) -> AgentResult<()> {
        self.client.close();
        driver_result(self.driver.await)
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

pub(crate) async fn serve_peer<T>(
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
// shims at launch time so adapters can be installed after Worker startup.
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
