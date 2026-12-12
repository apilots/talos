use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v2::{
    schema, ActiveSession, ConnectionTo, InitializeOutcome, Responder,
};
use agent_client_protocol::{
    AcpAgent, AcpAgentConfig, Agent, Client, ConnectionTermination, Error,
};
use talos_agent::{AgentOperationControl, AgentResult};
use talos_error::{ErrorCode, TalosError};
use talos_run_control::{RunTask, RunTaskCompletion};
use tokio::sync::{mpsc, oneshot};

use crate::interaction::Interaction;

const SESSION_EVENT_CAPACITY: usize = 256;

pub(crate) enum Incoming {
    Update(Box<schema::SessionUpdate>),
    Interaction(Box<Interaction>),
}

type Routes = Arc<Mutex<HashMap<String, Route>>>;
type SessionConfigOptions = Arc<Mutex<Vec<schema::SessionConfigOption>>>;

#[derive(Clone)]
struct Route {
    work: Arc<Mutex<crate::work::Work>>,
    sender: mpsc::Sender<Incoming>,
    config_options: SessionConfigOptions,
}

/// A command-only shared SDK connection. Session event queues are native routes,
/// not a second Talos Agent or execution index.
#[derive(Clone)]
pub(crate) struct Handle {
    pub(crate) connection: ConnectionTo<Agent>,
    pub(crate) initialize: Arc<schema::InitializeResponse>,
    routes: Routes,
}

pub(crate) struct NativeSession {
    pub(crate) session: ActiveSession<Agent>,
    pub(crate) incoming: mpsc::Receiver<Incoming>,
    pub(crate) config_options: SessionConfigOptions,
}

pub(crate) struct Connection {
    handle: Handle,
    stop: oneshot::Sender<()>,
    driver: RunTask<Result<ConnectionTermination, Error>>,
}

impl Connection {
    pub(crate) async fn start(
        launch: AcpAgentConfig,
        control: AgentOperationControl,
    ) -> AgentResult<Self> {
        let (ready_tx, mut ready) = oneshot::channel();
        let (stop, stop_rx) = oneshot::channel();
        let routes = Routes::default();
        let update_routes = routes.clone();
        let permission_routes = routes.clone();
        let form_routes = routes.clone();
        let driver_routes = routes.clone();
        let mut driver = control.tasks().spawn(move |cancellation| async move {
            let result = Client
                .v2()
                .name("talos")
                .on_receive_notification(
                    async move |update: schema::UpdateSessionNotification, _: ConnectionTo<Agent>| {
                        route(&update_routes, &update.session_id, Incoming::Update(Box::new(update.update))).await
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(
                    async move |request: schema::RequestPermissionRequest,
                                responder: Responder<schema::RequestPermissionResponse>,
                                _: ConnectionTo<Agent>| {
                        let id = request.session_id.clone();
                        route(&permission_routes, &id, Incoming::Interaction(Box::new(Interaction::Permission { request: Box::new(request), responder }))).await
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |request: schema::CreateElicitationRequest,
                                responder: Responder<schema::CreateElicitationResponse>,
                                _: ConnectionTo<Agent>| {
                        let schema::ElicitationScope::Session(scope) = request.scope() else {
                            return responder.respond_with_error(Error::invalid_params().data("Unsupported ACP elicitation scope; expected a Session"));
                        };
                        let Some((field, boolean, question)) = crate::interaction::question(&request) else {
                            return responder.respond_with_error(Error::invalid_params().data("Unsupported ACP elicitation; expected a single text, choice or boolean field"));
                        };
                        let interaction = Interaction::Form {
                            field, boolean, question,
                            call_id: scope.tool_call_id.as_ref().map(ToString::to_string),
                            responder,
                        };
                        route(&form_routes, &scope.session_id, Incoming::Interaction(Box::new(interaction))).await
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(AcpAgent::new(launch), async move |connection| {
                    let setup = async {
                        let outcome = connection
                            .send_initialize(schema::InitializeRequest::new(
                                ProtocolVersion::V2,
                                schema::Implementation::new("talos", env!("CARGO_PKG_VERSION")),
                            ).capabilities(schema::ClientCapabilities::new().elicitation(
                                schema::ElicitationCapabilities::new().form(schema::ElicitationFormCapabilities::new())
                            )))
                            .block_task()
                            .await?;
                        let initialize = match outcome {
                            InitializeOutcome::Initialized(response) => *response,
                            InitializeOutcome::LowerVersion(mismatch) => {
                                return Err(schema::Error::unsupported_protocol_version(
                                    mismatch.requested,
                                    &[mismatch.selected()],
                                ).into());
                            }
                            _ => return Err(Error::invalid_request().data("Unsupported ACP initialization outcome")),
                        };
                        if initialize.capabilities.session.is_none() {
                            return Err(Error::method_not_found().data("Agent does not advertise ACP V2 Sessions"));
                        }
                        ready_tx.send((connection.clone(), initialize)).map_err(|_| {
                            Error::internal_error().data("ACP Provider setup receiver closed")
                        })?;
                        Ok(connection.terminated().await)
                    };
                    tokio::select! {
                        result = setup => result,
                        _ = cancellation.requested() => Ok(ConnectionTermination::LocalShutdown),
                        _ = stop_rx => Ok(ConnectionTermination::LocalShutdown),
                    }
                })
                .await;
            driver_routes.lock().unwrap().clear();
            // The SDK owns process shutdown and process-group cleanup.
            RunTaskCompletion::Confirmed(result)
        }).map_err(|error| {
            TalosError::new(ErrorCode::ProviderUnavailable, format!("Cannot register ACP connection task: {error:?}"))
        })?;

        let cancellation = control.cancellation();
        tokio::select! {
            result = &mut ready => match result {
                Ok((connection, initialize)) => Ok(Self {
                    handle: Handle { connection, initialize: Arc::new(initialize), routes },
                    stop,
                    driver,
                }),
                Err(_) => {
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

    pub(crate) fn handle(&self) -> Handle {
        self.handle.clone()
    }

    pub(crate) async fn shutdown(self) -> AgentResult<()> {
        let _ = self.stop.send(());
        driver_result(self.driver.await)
    }
}

impl Handle {
    pub(crate) fn prompt_capabilities(&self) -> schema::PromptCapabilities {
        self.initialize
            .capabilities
            .session
            .as_ref()
            .and_then(|session| session.prompt.clone())
            .unwrap_or_default()
    }

    pub(crate) fn work(&self, id: &str) -> Option<Arc<Mutex<crate::work::Work>>> {
        self.routes
            .lock()
            .unwrap()
            .get(id)
            .map(|route| route.work.clone())
    }

    pub(crate) fn options(&self, id: &str) -> Option<Vec<schema::SessionConfigOption>> {
        self.routes
            .lock()
            .unwrap()
            .get(id)
            .map(|route| route.config_options.lock().unwrap().clone())
    }

    pub(crate) async fn create(&self, cwd: &Path) -> AgentResult<NativeSession> {
        self.start(cwd, None).await
    }

    pub(crate) async fn fork(
        &self,
        request: schema::ForkSessionRequest,
    ) -> AgentResult<NativeSession> {
        let cwd = request.cwd.clone();
        self.start(cwd.as_ref(), Some(request)).await
    }

    async fn start(
        &self,
        cwd: &Path,
        fork: Option<schema::ForkSessionRequest>,
    ) -> AgentResult<NativeSession> {
        let routes = self.routes.clone();
        let (ready_tx, ready) = oneshot::channel();
        // The ordered response callback installs the native route before the
        // SDK dispatches later updates, even when the agent completes quickly.
        let pending = match fork {
            Some(request) => self
                .connection
                .fork_session_from(request)
                .start_session()
                .map(|setup| Ok((setup.session, setup.response.config_options))),
            None => self
                .connection
                .build_session(cwd)
                .start_session()
                .map(|setup| Ok((setup.session, setup.response.config_options))),
        };
        pending
            .on_receiving_result(async move |result| {
                let result = result.and_then(|(session, options)| {
                    let (incoming, config_options) =
                        register(&routes, session.session_id(), options)?;
                    Ok(NativeSession {
                        session,
                        incoming,
                        config_options,
                    })
                });
                if let Err(Ok(native)) = ready_tx.send(result) {
                    routes
                        .lock()
                        .unwrap()
                        .remove(native.session.session_id().0.as_ref());
                    native.session.close().detach();
                }
                Ok(())
            })
            .map_err(crate::sdk_error)?;
        ready
            .await
            .map_err(|_| disconnected())?
            .map_err(crate::sdk_error)
    }

    /// Drain replay while waiting for the SDK response: a transcript may be
    /// larger than the live queue. Only the prefix ending at ReplayComplete counts.
    pub(crate) async fn replay(
        &self,
        id: &str,
        cwd: &Path,
    ) -> AgentResult<Vec<schema::SessionUpdate>> {
        let id = schema::SessionId::from(id.to_owned());
        let (mut incoming, _) = register(&self.routes, &id, vec![]).map_err(crate::sdk_error)?;
        let request = schema::ResumeSessionRequest::new(id.clone(), cwd)
            .replay_from(schema::ReplayFrom::Start(Default::default()));
        let response = self
            .connection
            .resume_session_from(request)
            .start_session()
            .block_task();
        tokio::pin!(response);
        let mut updates = Vec::new();
        let mut complete = false;
        let result = loop {
            tokio::select! {
                biased;
                Some(event) = incoming.recv() => match event {
                    Incoming::Update(update) if matches!(*update, schema::SessionUpdate::ReplayComplete(_)) => complete = true,
                    Incoming::Update(update) if !complete => updates.push(*update),
                    Incoming::Update(_) => {}
                    Incoming::Interaction(interaction) => {
                        let _ = interaction.cancel();
                    }
                },
                response = &mut response => break response,
            }
        };
        let closed = match result {
            Ok(setup) => setup.session.close().block_task().await.map(|_| ()),
            Err(error) => Err(error),
        };
        self.remove(&id);
        closed.map_err(crate::sdk_error)?;
        if !complete {
            return Err(TalosError::new(
                ErrorCode::ProviderUnavailable,
                "Incomplete native Session replay",
            ));
        }
        Ok(updates)
    }

    pub(crate) async fn resume(&self, id: &str, cwd: &Path) -> AgentResult<NativeSession> {
        let session_id = schema::SessionId::from(id.to_owned());
        let (incoming, config_options) =
            register(&self.routes, &session_id, Vec::new()).map_err(crate::sdk_error)?;
        let options = config_options.clone();
        let (ready_tx, ready) = oneshot::channel();
        let routes = self.routes.clone();
        let registration = self
            .connection
            .resume_session(session_id.clone(), cwd)
            .start_session()
            .on_receiving_result(async move |result| {
                let result = result.map(|setup| {
                    *options.lock().unwrap() = setup.response.config_options;
                    setup.session
                });
                if let Err(Ok(session)) = ready_tx.send(result) {
                    routes
                        .lock()
                        .unwrap()
                        .remove(session.session_id().0.as_ref());
                    session.close().detach();
                }
                Ok(())
            });
        if let Err(error) = registration {
            self.remove(&session_id);
            return Err(crate::sdk_error(error));
        }
        let result = match ready.await {
            Ok(result) => result,
            Err(_) => {
                self.remove(&session_id);
                return Err(disconnected());
            }
        };
        match result {
            Ok(session) => Ok(NativeSession {
                session,
                incoming,
                config_options,
            }),
            Err(error) => {
                self.remove(&session_id);
                Err(crate::sdk_error(error))
            }
        }
    }

    pub(crate) fn remove(&self, id: &schema::SessionId) {
        self.routes.lock().unwrap().remove(id.0.as_ref());
    }
}

fn register(
    routes: &Routes,
    id: &schema::SessionId,
    options: Vec<schema::SessionConfigOption>,
) -> Result<(mpsc::Receiver<Incoming>, SessionConfigOptions), Error> {
    let mut routes = routes.lock().unwrap();
    if routes.contains_key(id.0.as_ref()) {
        return Err(Error::invalid_request().data("ACP native Session is already attached"));
    }
    let (sender, receiver) = mpsc::channel(SESSION_EVENT_CAPACITY);
    let config_options = Arc::new(Mutex::new(options));
    routes.insert(
        id.0.to_string(),
        Route {
            work: Default::default(),
            sender,
            config_options: config_options.clone(),
        },
    );
    Ok((receiver, config_options))
}

async fn route(routes: &Routes, id: &schema::SessionId, incoming: Incoming) -> Result<(), Error> {
    let route = routes.lock().unwrap().get(id.0.as_ref()).cloned();
    match route {
        Some(route) => {
            match &incoming {
                Incoming::Update(update) => {
                    if let schema::SessionUpdate::ConfigOptionUpdate(options) = update.as_ref() {
                        *route.config_options.lock().unwrap() = options.config_options.clone();
                        return Ok(());
                    }
                    if route.work.lock().unwrap().observe(update) {
                        return Ok(());
                    }
                }
                Incoming::Interaction(_) => route.work.lock().unwrap().permission(),
            }
            route
                .sender
                .send(incoming)
                .await
                .map_err(Error::into_internal_error)
        }
        None => {
            Err(Error::invalid_request().data("ACP event targets an unattached native Session"))
        }
    }
}

fn driver_result(
    result: Result<Result<ConnectionTermination, Error>, tokio::task::JoinError>,
) -> AgentResult<()> {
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
