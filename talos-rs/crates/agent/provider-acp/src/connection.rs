use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v2::{schema, ActiveSession, ConnectionTo, Responder};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, Client, ConnectTo, Error};
use talos_agent::{AgentOperationControl, AgentResult};
use talos_error::{ErrorCode, TalosError};
use talos_run_control::{RunTask, RunTaskCompletion};
use tokio::sync::{mpsc, oneshot, watch};

use crate::interaction::Interaction;

const SESSION_EVENT_CAPACITY: usize = 256;
// Always leave room for the overflow signal and native idle acknowledgement.
const CONTROL_SLOTS: usize = 2;

pub(crate) enum Incoming {
    Update(Box<schema::SessionUpdate>),
    V1End(Box<Result<schema::IdleStateUpdate, Error>>),
    Interaction(Box<Interaction>),
    Overflow,
}

pub(crate) type Routes = Arc<Mutex<HashMap<String, Route>>>;
pub(crate) type SessionWork = Arc<Mutex<crate::work::Work>>;
type SessionConfigOptions = Arc<Mutex<Vec<schema::SessionConfigOption>>>;

#[derive(Clone)]
pub(crate) struct Route {
    work: Option<SessionWork>,
    sender: mpsc::Sender<Incoming>,
    title: Option<watch::Sender<Option<String>>>,
    title_checked: bool,
    fallback_title: Option<String>,
    config_options: SessionConfigOptions,
}

// The options Arc identifies this attachment even if the driver cleared the map.
pub(crate) struct RouteGuard {
    routes: Routes,
    id: schema::SessionId,
    options: SessionConfigOptions,
    release: bool,
}

impl Drop for RouteGuard {
    fn drop(&mut self) {
        if !self.release {
            return;
        }
        let mut routes = self.routes.lock().unwrap();
        let id = self.id.0.as_ref();
        if routes
            .get(id)
            .is_some_and(|route| Arc::ptr_eq(&route.config_options, &self.options))
        {
            routes.remove(id);
        }
    }
}

// Setup owns the route until a live Session takes it or native close finishes.
// Dropping a replay reader (including overflow) cannot cancel either barrier.
type AttachmentResult = oneshot::Receiver<Result<Attachment, Error>>;

struct Attachment {
    session: Session,
    route: Option<RouteGuard>,
}

impl Attachment {
    fn into_live(mut self, incoming: mpsc::Receiver<Incoming>) -> NativeSession {
        let route = self.route.take().expect("attached Session");
        NativeSession {
            session: self.session.clone(),
            incoming,
            config_options: route.options.clone(),
            _route: route,
        }
    }

    fn close(&mut self) -> oneshot::Receiver<Result<(), Error>> {
        let (done, closed) = oneshot::channel();
        let mut route = self.route.take().expect("attached Session");
        // If close fails, leave only this ID reserved until driver shutdown.
        route.release = false;
        let finish = move |result: Result<(), Error>| {
            route.release = result.is_ok();
            drop(route);
            let _ = done.send(result);
            std::future::ready(Ok(()))
        };
        match &self.session {
            Session::V2(session) => {
                let _ = session.close().map(|_| Ok(())).on_receiving_result(finish);
            }
            Session::V1(session) => {
                if let Some(request) = session.close_request() {
                    let _ = request.on_receiving_result(finish);
                } else {
                    // Without native close, the load response itself ends replay.
                    drop(finish(Ok(())));
                }
            }
        }
        closed
    }
}

impl Drop for Attachment {
    fn drop(&mut self) {
        if self.route.is_some() {
            drop(self.close());
        }
    }
}

/// A command-only shared SDK connection. Session event queues are native routes,
/// not a second Talos Agent or execution index.
#[derive(Clone)]
pub(crate) struct Handle {
    pub(crate) peer: Peer,
    routes: Routes,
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
}

struct V2Client(ClientSetup);

impl ConnectTo<Agent> for V2Client {
    async fn connect_to(self, agent: impl ConnectTo<Client>) -> Result<(), Error> {
        let Self(setup) = self;
        let update_routes = setup.routes.clone();
        let permission_routes = setup.routes.clone();
        let form_routes = setup.routes.clone();
        let client = Client
            .v2()
            .name("talos")
            .on_receive_notification(
                async move |update: schema::UpdateSessionNotification, _: ConnectionTo<Agent>| {
                    route(
                        &update_routes,
                        &update.session_id,
                        Incoming::Update(Box::new(update.update)),
                    )
                    .await
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: schema::RequestPermissionRequest,
                            responder: Responder<schema::RequestPermissionResponse>,
                            _: ConnectionTo<Agent>| {
                    let id = request.session_id.clone();
                    let permission = Interaction::Permission {
                        request: Box::new(request),
                        responder: crate::interaction::PermissionResponder::V2(responder),
                    };
                    route(
                        &permission_routes,
                        &id,
                        Incoming::Interaction(Box::new(permission)),
                    )
                    .await
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: schema::CreateElicitationRequest,
                            responder: Responder<schema::CreateElicitationResponse>,
                            _: ConnectionTo<Agent>| {
                    let schema::ElicitationScope::Session(scope) = request.scope() else {
                        return responder.respond_with_error(
                            Error::invalid_params().data("Expected a Session for ACP elicitation"),
                        );
                    };
                    let Some((field, boolean, question)) = crate::interaction::question(&request)
                    else {
                        return responder.respond_with_error(
                            Error::invalid_params()
                                .data("Expected one text, choice or boolean field"),
                        );
                    };
                    let interaction = Interaction::Form {
                        field,
                        boolean,
                        question,
                        call_id: scope.tool_call_id.as_ref().map(ToString::to_string),
                        responder,
                    };
                    route(
                        &form_routes,
                        &scope.session_id,
                        Incoming::Interaction(Box::new(interaction)),
                    )
                    .await
                },
                agent_client_protocol::on_receive_request!(),
            );
        client
            .connect_with(agent, async move |connection| {
                let request = schema::InitializeRequest::new(
                    ProtocolVersion::V2,
                    schema::Implementation::new("talos", env!("CARGO_PKG_VERSION")),
                )
                .capabilities(
                    schema::ClientCapabilities::new().elicitation(
                        schema::ElicitationCapabilities::new()
                            .form(schema::ElicitationFormCapabilities::new()),
                    ),
                );
                let initialize = connection.send_request(request).block_task().await?;
                if initialize.capabilities.session.is_none() {
                    return Err(
                        Error::method_not_found().data("Agent does not advertise ACP V2 Sessions")
                    );
                }
                serve_peer(
                    setup.ready,
                    Peer::V2(connection.clone(), Arc::new(initialize)),
                    connection.terminated(),
                )
                .await
            })
            .await
    }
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
    if !cfg!(windows) || env.keys().any(|key| key.eq_ignore_ascii_case("PATH")) {
        return launch;
    }
    let Some(command) = talos_fs::find_executable_on_path(launch.command()) else {
        return launch;
    };
    AcpAgentConfig::new(command)
        .args(launch.arguments())
        .envs(env)
}

impl Connection {
    pub(crate) async fn start(
        launch: AcpAgentConfig,
        allow_v1: bool,
        control: AgentOperationControl,
    ) -> AgentResult<Self> {
        let launch = resolve_launch(launch);
        let (ready_tx, mut ready) = mpsc::channel(1);
        let (stop, stop_rx) = oneshot::channel();
        let routes = Routes::default();
        let client = ClientSetup {
            routes: routes.clone(),
            ready: ready_tx,
        };
        let driver_routes = routes.clone();
        let mut driver = control
            .tasks()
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

        let cancellation = control.cancellation();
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

fn system_prompt(text: String) -> schema::SystemPrompt {
    schema::SystemPrompt::new(vec![schema::ContentBlock::from(text)])
}

impl Handle {
    // The SDK can still be reaping the process after its transport is lost.
    pub(crate) fn disconnected(&self) -> bool {
        match &self.peer {
            Peer::V2(peer, _) => peer.is_incoming_closed() || peer.termination().is_some(),
            Peer::V1(peer) => {
                peer.connection.is_incoming_closed() || peer.connection.termination().is_some()
            }
        }
    }

    pub(crate) fn v2(&self) -> AgentResult<&ConnectionTo<Agent>> {
        match &self.peer {
            Peer::V2(connection, _) => Ok(connection),
            Peer::V1(_) => Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Operation requires ACP V2",
            )),
        }
    }

    pub(crate) fn capabilities(&self) -> talos_types::AgentSessionCapabilities {
        let v2 = matches!(self.peer, Peer::V2(..));
        talos_types::AgentSessionCapabilities {
            dynamic_input: v2,
            background_work: v2,
            native_history: match &self.peer {
                Peer::V1(peer) => peer.capabilities.load_session,
                Peer::V2(..) => true,
            },
            account_status: match &self.peer {
                Peer::V1(peer) => peer.capabilities.auth.status.is_some(),
                Peer::V2(_, init) => {
                    init.capabilities
                        .auth
                        .as_ref()
                        .is_some_and(|a| a.status.is_some())
                        || init.capabilities.quota.is_some()
                }
            },
        }
    }

    pub(crate) fn supports_system_prompt(&self) -> bool {
        match &self.peer {
            Peer::V1(peer) => peer
                .capabilities
                .session_capabilities
                .system_prompt
                .is_some(),
            Peer::V2(_, init) => init
                .capabilities
                .session
                .as_ref()
                .is_some_and(|s| s.system_prompt.is_some()),
        }
    }

    pub(crate) fn can_fork(&self) -> bool {
        match &self.peer {
            Peer::V1(peer) => {
                peer.capabilities.load_session
                    && peer.capabilities.session_capabilities.fork.is_some()
            }
            Peer::V2(_, init) => init
                .capabilities
                .session
                .as_ref()
                .is_some_and(|s| s.fork.is_some()),
        }
    }

    pub(crate) fn prompt_capabilities(&self) -> schema::PromptCapabilities {
        let initialize = match &self.peer {
            Peer::V2(_, initialize) => initialize,
            Peer::V1(v1) => return v1.prompt_capabilities(),
        };
        initialize
            .capabilities
            .session
            .as_ref()
            .and_then(|session| session.prompt.clone())
            .unwrap_or_default()
    }

    pub(crate) fn owns_work(&self, id: &str, work: &SessionWork) -> bool {
        self.routes
            .lock()
            .unwrap()
            .get(id)
            .and_then(|route| route.work.as_ref())
            .is_some_and(|attached| Arc::ptr_eq(attached, work))
    }

    // Start observing only after setup/replay so a fork cannot inherit a replayed title.
    pub(crate) fn observe_title(&self, id: &str, prompt: &[schema::ContentBlock]) {
        if let Some(route) = self.routes.lock().unwrap().get_mut(id) {
            if route.title.is_none() {
                route.fallback_title = prompt.iter().find_map(|block| match block {
                    schema::ContentBlock::Text(text) => crate::prompt::native_title(&text.text),
                    _ => None,
                });
                route.title = Some(watch::Sender::new(None));
            }
        }
    }

    pub(crate) async fn title(&self, id: &str) -> Option<String> {
        let (mut title, fallback) = {
            let mut routes = self.routes.lock().unwrap();
            let route = routes.get_mut(id)?;
            let title = route.title.as_ref()?;
            if route.title_checked {
                return title
                    .borrow()
                    .clone()
                    .or_else(|| route.fallback_title.clone());
            }
            route.title_checked = true;
            (title.subscribe(), route.fallback_title.clone())
        };
        // Only the first lookup allows a short grace period after idle.
        // Later updates stay available for the next successful settlement.
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            title.wait_for(Option::is_some),
        )
        .await;
        let current = title.borrow().clone().or(fallback);
        current
    }

    pub(crate) fn options(&self, id: &str) -> Option<Vec<schema::SessionConfigOption>> {
        self.routes
            .lock()
            .unwrap()
            .get(id)
            .map(|route| route.config_options.lock().unwrap().clone())
    }

    pub(crate) async fn create(
        &self,
        cwd: &Path,
        work: SessionWork,
        instructions: Option<String>,
    ) -> AgentResult<NativeSession> {
        match &self.peer {
            Peer::V1(peer) => peer.create(&self.routes, cwd, instructions).await,
            Peer::V2(..) => self.start(cwd, None, work, instructions).await,
        }
    }

    pub(crate) async fn fork(
        &self,
        source: &str,
        cwd: &Path,
        cursor: schema::CursorId,
    ) -> AgentResult<String> {
        if let Peer::V1(peer) = &self.peer {
            return peer.fork(source, cwd, cursor).await;
        }
        let request = schema::ForkSessionRequest::new(source.to_owned(), cwd).cursor_id(cursor);
        let native = self
            .start(cwd, Some(request), Default::default(), None)
            .await?;
        native.session.close().await.map_err(crate::sdk_error)?;
        Ok(native.session.session_id().to_string())
    }

    async fn start(
        &self,
        cwd: &Path,
        fork: Option<schema::ForkSessionRequest>,
        work: SessionWork,
        instructions: Option<String>,
    ) -> AgentResult<NativeSession> {
        let routes = self.routes.clone();
        let (ready_tx, ready) = oneshot::channel();
        // The ordered response callback installs the native route before the
        // SDK dispatches later updates, even when the agent completes quickly.
        let pending = match fork {
            Some(request) => self
                .v2()?
                .fork_session_from(request)
                .start_session()
                .map(|setup| Ok((setup.session, setup.response.config_options))),
            None => self
                .v2()?
                .build_session_from(
                    schema::NewSessionRequest::new(cwd)
                        .system_prompt(instructions.map(system_prompt)),
                )
                .start_session()
                .map(|setup| Ok((setup.session, setup.response.config_options))),
        };
        pending
            .on_receiving_result(async move |result| {
                let result = result.and_then(|(session, options)| {
                    let (incoming, config_options, guard) =
                        register(&routes, session.session_id(), options, Some(work))?;
                    Ok(NativeSession {
                        session: Session::V2(session),
                        incoming,
                        config_options,
                        _route: guard,
                    })
                });
                if let Err(Ok(NativeSession {
                    session: Session::V2(session),
                    ..
                })) = ready_tx.send(result)
                {
                    session.close().detach();
                }
                Ok(())
            })
            .map_err(crate::sdk_error)?;
        await_ready(ready).await
    }

    // The SDK callback, not the caller, owns the reservation during setup.
    // A cancelled waiter drops the Attachment even if setup completes later.
    fn attach(
        &self,
        id: &str,
        cwd: &Path,
        work: Option<SessionWork>,
        instructions: Option<String>,
    ) -> AgentResult<(mpsc::Receiver<Incoming>, AttachmentResult)> {
        let id = schema::SessionId::from(id.to_owned());
        let replay = work.is_none();
        let work = matches!(self.peer, Peer::V2(..)).then(|| work.unwrap_or_default());
        let (incoming, options, guard) =
            register(&self.routes, &id, vec![], work).map_err(crate::sdk_error)?;
        let (ready_tx, ready) = oneshot::channel();
        let finish =
            async move |result: Result<(Session, Vec<schema::SessionConfigOption>), Error>| {
                let result = result.map(|(session, config)| {
                    *options.lock().unwrap() = config;
                    Attachment {
                        session,
                        route: Some(guard),
                    }
                });
                let _ = ready_tx.send(result);
                Ok(())
            };
        match &self.peer {
            Peer::V2(peer, _) => {
                let mut request = schema::ResumeSessionRequest::new(id, cwd)
                    .system_prompt(instructions.map(system_prompt));
                if replay {
                    request = request.replay_from(schema::ReplayFrom::Start(Default::default()));
                }
                peer.resume_session_from(request)
                    .start_session()
                    .map(|setup| Ok((Session::V2(setup.session), setup.response.config_options)))
                    .on_receiving_result(finish)
            }
            Peer::V1(peer) => peer
                .resume(&self.routes, cwd, id, replay, instructions)?
                .on_receiving_result(finish),
        }
        .map_err(crate::sdk_error)?;
        Ok((incoming, ready))
    }

    pub(crate) async fn replay(
        &self,
        id: &str,
        cwd: &Path,
        mut observe: impl FnMut(schema::SessionUpdate),
    ) -> AgentResult<()> {
        let (mut incoming, ready) = self.attach(id, cwd, None, None)?;
        let mut complete = false;
        let mut attachment = drain_replay(&mut incoming, ready, |update| {
            if matches!(update, schema::SessionUpdate::ReplayComplete(_)) {
                complete = true;
            } else if !complete {
                observe(update);
            }
        })
        .await?;
        await_ready(attachment.close()).await?;
        if !complete && matches!(self.peer, Peer::V2(..)) {
            return Err(TalosError::new(
                ErrorCode::ProviderUnavailable,
                "Incomplete native Session replay",
            ));
        }
        Ok(())
    }

    pub(crate) async fn resume(
        &self,
        id: &str,
        cwd: &Path,
        work: SessionWork,
        instructions: Option<String>,
    ) -> AgentResult<NativeSession> {
        let (mut incoming, ready) = self.attach(id, cwd, Some(work), instructions)?;
        let attachment = match self.peer {
            Peer::V1(_) => drain_replay(&mut incoming, ready, drop).await?,
            Peer::V2(..) => await_ready(ready).await?,
        };
        Ok(attachment.into_live(incoming))
    }
}

// Both protocols can replay more updates than the bounded Session queue holds.
async fn drain_replay(
    incoming: &mut mpsc::Receiver<Incoming>,
    mut ready: AttachmentResult,
    mut observe: impl FnMut(schema::SessionUpdate),
) -> AgentResult<Attachment> {
    loop {
        tokio::select! {
            biased;
            Some(event) = incoming.recv() => match event {
                Incoming::Update(update) => observe(*update),
                Incoming::Interaction(action) => { let _ = action.cancel(); }
                Incoming::V1End(_) => {}
                Incoming::Overflow => return Err(crate::sdk_error(Error::internal_error().data("ACP replay queue overflow"))),
            },
            result = &mut ready => return result.map_err(|_| disconnected())?.map_err(crate::sdk_error),
        }
    }
}

pub(crate) fn register(
    routes: &Routes,
    id: &schema::SessionId,
    options: Vec<schema::SessionConfigOption>,
    work: Option<SessionWork>,
) -> Result<(mpsc::Receiver<Incoming>, SessionConfigOptions, RouteGuard), Error> {
    let mut entries = routes.lock().unwrap();
    if entries.contains_key(id.0.as_ref()) {
        return Err(Error::invalid_request().data("ACP native Session is already attached"));
    }
    if let Some(work) = &work {
        work.lock().unwrap().attach(id);
    }
    let (sender, receiver) = mpsc::channel(SESSION_EVENT_CAPACITY + CONTROL_SLOTS);
    let config_options = Arc::new(Mutex::new(options));
    entries.insert(
        id.0.to_string(),
        Route {
            work,
            sender,
            title: None,
            title_checked: false,
            fallback_title: None,
            config_options: config_options.clone(),
        },
    );
    let guard = RouteGuard {
        routes: routes.clone(),
        id: id.clone(),
        options: config_options.clone(),
        release: true,
    };
    Ok((receiver, config_options, guard))
}

pub(crate) async fn route(
    routes: &Routes,
    id: &schema::SessionId,
    incoming: Incoming,
) -> Result<(), Error> {
    let Some(route) = routes.lock().unwrap().get(id.0.as_ref()).cloned() else {
        // Notifications can still arrive after detach.
        if let Incoming::Interaction(interaction) = incoming {
            interaction.cancel()?;
        }
        return Ok(());
    };
    match (&incoming, route.work) {
        (Incoming::Update(update), work) => {
            if let schema::SessionUpdate::SessionInfoUpdate(info) = update.as_ref() {
                if let Some(title) = route.title.filter(|_| !info.title.is_undefined()) {
                    title.send_replace(
                        info.title
                            .value()
                            .and_then(|s| crate::prompt::native_title(s)),
                    );
                }
                return Ok(());
            }
            if let schema::SessionUpdate::ConfigOptionUpdate(options) = update.as_ref() {
                *route.config_options.lock().unwrap() = options.config_options.clone();
                return Ok(());
            }
            if work.is_some_and(|work| work.lock().unwrap().observe(update)) {
                return Ok(());
            }
        }
        (Incoming::Interaction(_), Some(work)) => work.lock().unwrap().permission(),
        _ => {}
    }
    // Ordered SDK callbacks share one reader. Fail a slow consumer without
    // losing its native attachment or the acknowledgement of cancellation.
    let sender = route.sender;
    if sender.capacity() <= CONTROL_SLOTS {
        tokio::task::yield_now().await;
    }
    let terminal = matches!(&incoming, Incoming::V1End(_))
        || matches!(&incoming, Incoming::Update(update)
            if matches!(update.as_ref(), schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(_))));
    let capacity = sender.capacity();
    let dropped = if capacity <= CONTROL_SLOTS && !terminal {
        if capacity == CONTROL_SLOTS {
            let _ = sender.try_send(Incoming::Overflow);
        }
        Some(incoming)
    } else {
        sender
            .try_send(incoming)
            .err()
            .map(|error| error.into_inner())
    };
    if let Some(Incoming::Interaction(interaction)) = dropped {
        interaction.cancel()?;
    }
    Ok(())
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
