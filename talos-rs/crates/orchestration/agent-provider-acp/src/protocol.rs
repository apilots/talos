mod native;
mod native_lifecycle;
mod native_mapping;
mod startup;

use futures_util::FutureExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::{v1, v2, Agent, Error};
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
    V1Tool(v1::schema::SessionId, Box<v1::schema::ToolCall>),
    V2(Box<v2::schema::UpdateSessionNotification>),
    V1Done(Result<v1::schema::PromptResponse, Error>),
    V2Accepted(Result<v2::schema::PromptResponse, Error>),
}

#[derive(Clone, Default)]
struct UpdateRoute {
    sender: Arc<Mutex<Option<mpsc::Sender<Update>>>>,
}

impl UpdateRoute {
    async fn send(&self, update: Update) -> Result<(), Error> {
        let sender = self
            .sender
            .lock()
            .expect("ACP update route poisoned")
            .clone();
        if let Some(sender) = sender {
            let _ = sender.send(update).await;
        }
        Ok(())
    }

    fn close(&self) {
        self.sender
            .lock()
            .expect("ACP update route poisoned")
            .take();
    }

    fn subscribe(&self) -> (mpsc::Sender<Update>, mpsc::Receiver<Update>) {
        let (tx, rx) = mpsc::channel(256);
        self.sender
            .lock()
            .expect("ACP update route poisoned")
            .replace(tx.clone());
        (tx, rx)
    }
}

#[derive(Clone)]
enum Options {
    V1(Vec<v1::schema::SessionConfigOption>),
    V2(Vec<v2::schema::SessionConfigOption>),
}

#[derive(Clone)]
enum NegotiatedPromptCapabilities {
    V1(v1::schema::PromptCapabilities),
    V2(Box<v2::schema::PromptCapabilities>),
}

#[derive(Default)]
struct InputCapabilities {
    prompt: Option<NegotiatedPromptCapabilities>,
    commands: Vec<v2::schema::AvailableCommand>,
}

enum Connection {
    V1(v1::ConnectionTo<Agent>, v1::schema::SessionId),
    V2(v2::ConnectionTo<Agent>, Option<v2::schema::SessionId>),
}

#[derive(Clone, Copy)]
pub(crate) enum PeerMode {
    Execution,
    Management,
}

pub(crate) struct PeerSetup {
    pub management_only: bool,
    pub selection_state: crate::configuration::SelectionState,
    pub cwd: PathBuf,
    pub workspace_root: PathBuf,
    pub saved: Option<SessionId>,
    pub fork: Option<(v2::schema::SessionId, Option<String>)>,
    pub initial_context: Option<talos_agent::AgentContext>,
    pub initial_config: Option<Vec<talos_agent_api::AgentNativeInitialConfigOption>>,
    pub trusted_context: crate::AcpTrustedContext,
}

#[derive(Clone)]
struct Startup {
    management_only: bool,
    cwd: PathBuf,
    trusted_context: crate::AcpTrustedContext,
    saved: Option<SessionId>,
    fork: Option<(v2::schema::SessionId, Option<String>)>,
    initial_config: Option<Vec<talos_agent_api::AgentNativeInitialConfigOption>>,
    native_capabilities: Arc<Mutex<Option<v2::schema::SessionCapabilities>>>,
    providers_capability: Arc<Mutex<bool>>,
    auth_status_capability: Arc<Mutex<bool>>,
    native_directories: Vec<v2::schema::AbsolutePath>,
    replay: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    ready: Arc<Mutex<Option<oneshot::Sender<Connection>>>>,
    updates: UpdateRoute,
    activity: Arc<crate::activity::Activity>,
    options: Arc<Mutex<Option<Options>>>,
    input: Arc<Mutex<InputCapabilities>>,
    resources: Option<crate::resources::McpCallbacks>,
    resource_context: Arc<Mutex<Option<talos_agent::AgentContext>>>,
}

/// Single owner of the negotiated session and its stdio driver.
pub(crate) struct Peer {
    selection_state: Mutex<crate::configuration::SelectionState>,
    pub(crate) management_only: bool,
    native_directories: Vec<v2::schema::AbsolutePath>,
    cwd: PathBuf,
    native_capabilities: Arc<Mutex<Option<v2::schema::SessionCapabilities>>>,
    providers_capability: Arc<Mutex<bool>>,
    auth_status_capability: Arc<Mutex<bool>>,
    connection: Connection,
    error: Arc<Mutex<Option<Error>>>,
    activity: Arc<crate::activity::Activity>,
    pub(crate) output: Arc<crate::output::Output>,
    updates: UpdateRoute,
    shutdown: Option<oneshot::Sender<()>>,
    task: RunTask<Result<(), Error>>,
    options: Arc<Mutex<Option<Options>>>,
    input: Arc<Mutex<InputCapabilities>>,
    resource_context: Arc<Mutex<Option<talos_agent::AgentContext>>>,
}

impl Peer {
    pub(crate) async fn start<P: AcpLaunch>(
        setup: PeerSetup,
        control: &AgentOperationControl,
        activity: Arc<crate::activity::Activity>,
        resolver: Option<crate::AcpResourceResolver>,
    ) -> AgentResult<Self> {
        let PeerSetup {
            management_only,
            selection_state,
            cwd,
            workspace_root,
            saved,
            fork,
            initial_context,
            initial_config,
            trusted_context,
        } = setup;
        let mut native_directories = Vec::new();
        for root in std::iter::once(&workspace_root).chain(&trusted_context.additional_directories)
        {
            if root != &cwd
                && !native_directories
                    .iter()
                    .any(|path: &v2::schema::AbsolutePath| &path.0 == root)
            {
                native_directories.push(v2::schema::AbsolutePath::new(root.clone()));
            }
        }
        let (ready, connected) = oneshot::channel();
        let (shutdown, closed) = oneshot::channel();
        let updates = UpdateRoute::default();
        let options = Arc::new(Mutex::new(None));
        let input = Arc::new(Mutex::new(InputCapabilities::default()));
        let native_capabilities = Arc::new(Mutex::new(None));
        let providers_capability = Arc::new(Mutex::new(false));
        let auth_status_capability = Arc::new(Mutex::new(false));
        if saved.is_some() && !management_only {
            activity.begin_replay().await;
        }
        let output = activity.output.clone();
        let resource_context = Arc::new(Mutex::new(if saved.is_none() {
            initial_context
        } else {
            None
        }));
        let resources = resolver.map(|resolver| {
            let scope = resource_context.clone();
            let observed = activity.clone();
            let interactions = activity.clone();
            crate::resources::McpCallbacks {
                resolve: Arc::new(move |session_id, tool_call_id| {
                    let observed = observed.clone();
                    let scope = scope.clone();
                    let resolver = resolver.clone();
                    Box::pin(async move {
                        observed.require_session(session_id.as_deref()).await?;
                        let context = scope
                            .lock()
                            .expect("ACP resource context poisoned")
                            .clone()
                            .ok_or_else(|| {
                                TalosError::new(
                                    ErrorCode::ServiceUnavailable,
                                    "External Agent has no admitted foreground tool context",
                                )
                            })?;
                        observed
                            .require_tool_context(
                                session_id.as_deref().ok_or_else(|| {
                                    TalosError::new(
                                        ErrorCode::InvalidRequest,
                                        "External tools require a Session scope",
                                    )
                                })?,
                                tool_call_id.as_deref(),
                                &context.turn_id,
                            )
                            .await?;
                        let resources = resolver(&context).await?;
                        resources.check_active()?;
                        Ok(resources)
                    })
                }),
                interact: Arc::new(move |scope, action| {
                    let interactions = interactions.clone();
                    Box::pin(async move { interactions.host_interaction(scope, action).await })
                }),
            }
        });
        let startup = Startup {
            management_only,
            cwd: cwd.clone(),
            trusted_context,
            saved,
            fork,
            initial_config,
            native_capabilities: native_capabilities.clone(),
            providers_capability: providers_capability.clone(),
            auth_status_capability: auth_status_capability.clone(),
            native_directories: native_directories.clone(),
            replay: Default::default(),
            ready: Arc::new(Mutex::new(Some(ready))),
            updates: updates.clone(),
            activity: activity.clone(),
            options: options.clone(),
            input: input.clone(),
            resources,
            resource_context: resource_context.clone(),
        };
        let error = Arc::new(Mutex::new(None));
        let failure = error.clone();
        let observer = activity.clone();
        let route = updates.clone();
        let mut task = control
            .tasks()
            .spawn(move |cancellation| async move {
                let result = tokio::select! {
                    result = startup.connect::<P>() => result,
                    _ = closed => Ok(()),
                    _ = cancellation.requested() => Ok(()),
                };
                *failure.lock().expect("ACP connection failure poisoned") =
                    result.as_ref().err().cloned();
                route.close();
                let observation = if management_only {
                    Ok(())
                } else {
                    observer.disconnected().await
                };
                let result = match observation {
                    Ok(()) => result,
                    Err(error) => Err(Error::into_internal_error(error)),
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
            selection_state: Mutex::new(selection_state),
            management_only,
            native_directories,
            cwd,
            native_capabilities,
            providers_capability,
            auth_status_capability,
            connection,
            error,
            activity,
            output,
            updates,
            shutdown: Some(shutdown),
            task,
            options,
            input,
            resource_context,
        })
    }

    pub(crate) fn disconnected(&self) -> TalosError {
        match self
            .error
            .lock()
            .expect("ACP connection failure poisoned")
            .clone()
        {
            Some(error) => protocol_error(error),
            None => TalosError::new(
                ErrorCode::ProviderUnavailable,
                "The external Agent disconnected before completing the prompt",
            ),
        }
    }

    pub(crate) fn supports_background_state(&self) -> bool {
        matches!(self.connection, Connection::V2(..))
    }

    pub(crate) fn is_terminated(&self) -> bool {
        match &self.connection {
            Connection::V1(connection, _) => connection.terminated().now_or_never().is_some(),
            Connection::V2(connection, _) => connection.terminated().now_or_never().is_some(),
        }
    }

    pub(crate) async fn configure(
        &self,
        selection: &talos_types::ModelSelection,
    ) -> AgentResult<()> {
        let (model_override, reasoning_override) = {
            let mut state = self
                .selection_state
                .lock()
                .expect("ACP selection state poisoned");
            state.reconcile(selection);
            (state.model_override, state.reasoning_override)
        };
        for _ in 0..2 {
            let previous = self
                .options
                .lock()
                .expect("ACP configuration poisoned")
                .clone();
            let next = match (&self.connection, &previous) {
                (Connection::V1(connection, id), Some(Options::V1(options))) => {
                    let Some(request) = crate::configuration::v1_next(id, options, selection)
                    else {
                        return Ok(());
                    };
                    let response = connection
                        .send_request(request)
                        .block_task()
                        .await
                        .map_err(protocol_error)?;
                    if response.config_options == *options {
                        return Err(TalosError::new(
                            ErrorCode::ProviderUnavailable,
                            "The external Agent did not apply its selected configuration",
                        ));
                    }
                    Options::V1(response.config_options)
                }
                (Connection::V2(connection, Some(id)), Some(Options::V2(options))) => {
                    let mut effective = selection.clone();
                    if reasoning_override {
                        effective.reasoning_effort = None;
                    }
                    if model_override {
                        let Some(model) = options.iter().find(|option| {
                            option.category == Some(v2::schema::SessionConfigOptionCategory::Model)
                        }) else {
                            return Ok(());
                        };
                        let v2::schema::SessionConfigKind::Select(model) = &model.kind else {
                            return Ok(());
                        };
                        effective.model_ref.id = model.current_value.0.to_string();
                    }
                    let Some(request) = crate::configuration::v2_next(id, options, &effective)
                    else {
                        return Ok(());
                    };
                    let response = connection
                        .send_request(request)
                        .block_task()
                        .await
                        .map_err(protocol_error)?;
                    if response.config_options == *options {
                        return Err(TalosError::new(
                            ErrorCode::ProviderUnavailable,
                            "The external Agent did not apply its selected configuration",
                        ));
                    }
                    Options::V2(response.config_options)
                }
                _ => return Ok(()),
            };
            *self.options.lock().expect("ACP configuration poisoned") = Some(next);
        }
        Ok(())
    }

    pub(crate) async fn submit_input(
        &self,
        delivery: talos_agent::SessionTurnInputDelivery,
        reader: Option<&dyn talos_agent::AttachmentReader>,
        scope: &talos_agent::TurnFileScope,
        cancellation: &talos_run_control::Cancellation,
    ) -> AgentResult<()> {
        let Connection::V2(connection, Some(id)) = &self.connection else {
            delivery.reject(TalosError::new(
                ErrorCode::InvalidRequest,
                "ACP v1 does not support input during a running prompt",
            ));
            return Ok(());
        };
        if cancellation.is_requested() {
            delivery.reject(crate::cancelled());
            return Ok(());
        }
        let (caps, commands) = self.v2_input_capabilities()?;
        let materialized = tokio::select! {
            biased;
            _=cancellation.requested()=>{delivery.reject(crate::cancelled()); return Ok(());},
            result=crate::input::v2(delivery.input(),reader,scope,&caps,&commands)=>result,
        };
        let contents = match materialized {
            Ok(contents) => contents,
            Err(error) => {
                delivery.reject(error);
                return Ok(());
            }
        };
        if cancellation.is_requested() {
            delivery.reject(crate::cancelled());
            return Ok(());
        }
        let key = v2::schema::IdempotencyKey::new(delivery.input().message_id.as_str()).map_err(
            |error| TalosError::internal_with_source("Invalid ACP live input identity", error),
        )?;
        connection
            .send_request(v2::schema::PromptRequest::new(id.clone(), contents).idempotency_key(key))
            .on_receiving_result(move |result| async move {
                match result {
                    Ok(_) => delivery.accept(),
                    Err(error) => delivery.reject(protocol_error(error)),
                }
                Ok(())
            })
            .map_err(protocol_error)
    }

    fn v2_input_capabilities(
        &self,
    ) -> AgentResult<(
        v2::schema::PromptCapabilities,
        Vec<v2::schema::AvailableCommand>,
    )> {
        let input = self.input.lock().expect("ACP input capabilities poisoned");
        match &input.prompt {
            Some(NegotiatedPromptCapabilities::V2(caps)) => {
                Ok((caps.as_ref().clone(), input.commands.clone()))
            }
            _ => Err(TalosError::internal(
                "ACP input capabilities were not initialized",
            )),
        }
    }

    pub(crate) async fn unsubscribe(&self) -> AgentResult<()> {
        self.activity.end_turn().await?;
        self.resource_context
            .lock()
            .expect("ACP resource context poisoned")
            .take();
        self.updates
            .sender
            .lock()
            .expect("ACP update route poisoned")
            .take();
        Ok(())
    }

    pub(crate) async fn prompt(
        &self,
        message: &talos_agent_api::AgentMessage,
        context: &talos_agent::AgentContext,
        reader: Option<&dyn talos_agent::AttachmentReader>,
        scope: &talos_agent::TurnFileScope,
    ) -> AgentResult<mpsc::Receiver<Update>> {
        if self.activity.is_foreground_running().await {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "External Agent foreground work has not settled",
            ));
        }
        self.activity.begin_turn(&context.turn_id).await;
        *self
            .resource_context
            .lock()
            .expect("ACP resource context poisoned") = Some(context.clone());
        let (completion, updates) = self.updates.subscribe();
        match &self.connection {
            Connection::V1(connection, id) => {
                let caps = match &self
                    .input
                    .lock()
                    .expect("ACP input capabilities poisoned")
                    .prompt
                {
                    Some(NegotiatedPromptCapabilities::V1(caps)) => caps.clone(),
                    _ => {
                        return Err(TalosError::internal(
                            "ACP input capabilities were not initialized",
                        ))
                    }
                };
                let contents = crate::input::v1(message, reader, scope, &caps).await?;
                connection
                    .send_request(v1::schema::PromptRequest::new(id.clone(), contents))
                    .on_receiving_result(move |result| async move {
                        let _ = completion.send(Update::V1Done(result)).await;
                        Ok(())
                    })
            }
            Connection::V2(connection, Some(id)) => {
                let (caps, commands) = self.v2_input_capabilities()?;
                let contents = crate::input::v2(message, reader, scope, &caps, &commands).await?;
                let key =
                    v2::schema::IdempotencyKey::new(context.turn_id.as_str()).map_err(|error| {
                        TalosError::internal_with_source("Invalid ACP prompt identity", error)
                    })?;
                connection
                    .send_request(
                        v2::schema::PromptRequest::new(id.clone(), contents).idempotency_key(key),
                    )
                    .on_receiving_result(move |result| async move {
                        let _ = completion.send(Update::V2Accepted(result)).await;
                        Ok(())
                    })
            }
            Connection::V2(_, None) => {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "The external Agent has no active native Session",
                ))
            }
        }
        .map_err(protocol_error)?;
        Ok(updates)
    }

    pub(crate) fn session_id(&self) -> AgentResult<SessionId> {
        match &self.connection {
            Connection::V1(_, id) => Ok(SessionId::V1(id.0.to_string())),
            Connection::V2(_, Some(id)) => Ok(SessionId::V2(id.0.to_string())),
            Connection::V2(_, None) => Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "The external Agent has no native Session binding",
            )),
        }
    }

    pub(crate) fn is_v1_session(&self, id: &v1::schema::SessionId) -> bool {
        matches!(&self.connection, Connection::V1(_, session) if session == id)
    }

    pub(crate) fn is_v2_session(&self, id: &v2::schema::SessionId) -> bool {
        matches!(&self.connection, Connection::V2(_, Some(session)) if session == id)
    }

    pub(crate) fn cancel(&self) -> AgentResult<()> {
        match &self.connection {
            Connection::V1(connection, id) => {
                connection.send_notification(v1::schema::CancelNotification::new(id.clone()))
            }
            Connection::V2(connection, Some(id)) => {
                connection.send_notification(v2::schema::CancelSessionNotification::new(id.clone()))
            }
            Connection::V2(_, None) => {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "The external Agent has no active native Session",
                ))
            }
        }
        .map_err(protocol_error)
    }

    pub(crate) async fn cancel_activity(
        &self,
        target: talos_agent_api::AgentActivityTarget,
    ) -> AgentResult<()> {
        use talos_agent_api::AgentActivityTarget;
        match (&self.connection, target) {
            (_, AgentActivityTarget::Foreground) => return self.cancel(),
            (
                Connection::V2(connection, Some(id)),
                AgentActivityTarget::ToolCall {
                    scope,
                    tool_call_id,
                },
            ) => connection
                .send_request(v2::schema::CancelToolCallRequest::new(
                    match scope {
                        talos_agent_api::AgentActivityScope::Root => id.clone(),
                        talos_agent_api::AgentActivityScope::Child { session_id } => {
                            session_id.into()
                        }
                    },
                    tool_call_id,
                ))
                .block_task()
                .await
                .map(|_| ()),
            (
                Connection::V2(connection, Some(id)),
                AgentActivityTarget::Terminal { scope, terminal_id },
            ) => connection
                .send_request(v2::schema::CancelTerminalRequest::new(
                    match scope {
                        talos_agent_api::AgentActivityScope::Root => id.clone(),
                        talos_agent_api::AgentActivityScope::Child { session_id } => {
                            session_id.into()
                        }
                    },
                    terminal_id,
                ))
                .block_task()
                .await
                .map(|_| ()),
            (Connection::V2(connection, _), AgentActivityTarget::Child { session_id }) => {
                connection.send_notification(v2::schema::CancelSessionNotification::new(session_id))
            }
            (Connection::V2(_, None), _) | (Connection::V1(_, _), _) => {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "ACP v1 does not support individual activity cancellation",
                ))
            }
        }
        .map_err(protocol_error)
    }

    pub(crate) async fn close(self) -> AgentResult<()> {
        let close = match &self.connection {
            Connection::V2(connection, Some(id)) if !self.management_only => tokio::time::timeout(
                CLOSE_TIMEOUT,
                connection
                    .send_request(v2::schema::CloseSessionRequest::new(id.clone()))
                    .block_task(),
            )
            .await
            .map_err(|_| {
                TalosError::new(ErrorCode::Timeout, "External Agent session close timed out")
            })
            .and_then(|result| result.map(|_| ()).map_err(protocol_error)),
            _ => Ok(()),
        };
        self.disconnect().await?;
        close
    }

    pub(crate) async fn disconnect(mut self) -> AgentResult<()> {
        drop(self.shutdown.take());
        self.task
            .await
            .map_err(|error| {
                TalosError::internal_with_source("External Agent task stopped", error)
            })?
            .map_err(protocol_error)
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
        Error(reason) => Err(match reason.error {
            Some(error) => protocol_error((*error).into()),
            None => TalosError::new(
                ErrorCode::ProviderUnavailable,
                "External Agent failed to complete the prompt",
            ),
        }),
        _ => Err(TalosError::new(
            ErrorCode::ProviderUnavailable,
            "External Agent returned an unsupported stop reason",
        )),
    }
}
