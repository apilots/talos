//! Desktop identity and enrollment over the existing management runtime.
use super::desktop_cloud::{CloudCall, DesktopCloud, SERVER_TICKET};
use async_trait::async_trait;
use serde::Serialize;
use std::{sync::Arc, time::Duration};
use talos_app_protocol::requests::{ClientRequest, ClientRequestParams};
use talos_app_server::AppServerApplication;
use talos_app_server::{ApplicationResponse, ApplicationResult};
use talos_auth::AuthService;
use talos_config::{Config, YamlConfigStore};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_service::{AccountService, Actor, TimelineSubscription};
use talos_types::{DesktopWorkerIdentityResponse, StartTurnRequest, SubscribeTimelineRequest};
use tokio::sync::Mutex;

pub(crate) struct DesktopApplication {
    service: Arc<talos_service::TalosService>,
    media: crate::desktop_media::DesktopMedia,
    account_change: Mutex<()>,
    pub(crate) config: Config,
    pub(crate) store: YamlConfigStore,
    pub(crate) account: AccountService,
    pub(crate) auth: Arc<dyn AuthService>,
    pub(crate) worker: Arc<Mutex<Option<talos_worker::RegisteredWorker>>>,
    pub(crate) execution: talos_worker::TalosWorker,
    pub(crate) rpc: Arc<talos_worker::WorkerRpcHost>,
    pub(crate) device_name: String,
    pub(crate) worker_failures: tokio::sync::watch::Sender<Option<talos_error::ApiError>>,
    local: Arc<dyn AppServerApplication>,
    cloud: tokio::sync::OnceCell<DesktopCloud>,
    pub(crate) host: Arc<crate::application_host::ApplicationHost>,
}

impl DesktopApplication {
    pub(crate) fn new(
        runtime: &crate::TalosApplicationRuntime,
        device_name: String,
        local: Arc<dyn AppServerApplication>,
        host: Arc<talos_app_server::DesktopHostBridge>,
    ) -> Self {
        Self {
            service: runtime.service.clone(),
            media: crate::desktop_media::DesktopMedia::new(host),
            account_change: Mutex::new(()),
            host: runtime.host.clone(),
            store: YamlConfigStore::new(runtime.config.source_path()),
            config: runtime.config.clone(),
            account: runtime.service.account.clone(),
            auth: runtime.auth_service.clone(),
            worker: runtime.worker_registration.clone(),
            execution: runtime
                .worker
                .clone()
                .expect("Desktop composition owns its embedded Worker"),
            rpc: runtime
                .worker_rpc
                .clone()
                .expect("Desktop composition owns its embedded Worker"),
            device_name,
            worker_failures: runtime.worker_failures.clone(),
            local,
            cloud: Default::default(),
        }
    }

    async fn cloud(&self) -> TalosResult<&DesktopCloud> {
        self.cloud
            .get_or_try_init(|| async { DesktopCloud::new(&self.config.cloud) })
            .await
    }

    async fn open_viewer(
        &self,
        actor: &Actor,
        ticket: String,
        viewer: crate::desktop_media::Viewer,
    ) -> TalosResult<()> {
        let cloud = if ticket.starts_with(SERVER_TICKET) {
            Some(self.cloud().await?)
        } else {
            None
        };
        self.media
            .open(&self.service, cloud, actor, ticket, viewer)
            .await
    }

    pub(crate) async fn stop_registration(&self) -> TalosResult<()> {
        #[cfg(feature = "relay-client")]
        self.host.stop_product_relay().await;
        if let Some(worker) = self.worker.lock().await.take() {
            worker.shutdown().await?;
        }
        Ok(())
    }

    async fn dispatch_host(
        &self,
        actor: &Actor,
        request: ClientRequest,
    ) -> TalosResult<serde_json::Value> {
        match request.params {
            ClientRequestParams::DesktopStreamOpen(params) => {
                let viewer = self.media.reserve(actor, params.stream_id)?;
                self.open_viewer(actor, params.ticket, viewer).await?;
                value(())
            }
            ClientRequestParams::DesktopStreamSend(params) => {
                self.media.send(actor, params)?;
                value(())
            }
            ClientRequestParams::DesktopStreamClose(params) => {
                self.media.close(actor, params)?;
                value(())
            }
            ClientRequestParams::DesktopWorkerIdentity(_) => value(self.worker_identity().await?),
            ClientRequestParams::DesktopWorkerEnroll(params) => {
                let _account_change = self.account_change.lock().await;
                value(self.enroll_worker(params.node_id, Some(actor)).await?)
            }
            _ => Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Unknown Desktop host method",
            )),
        }
    }

    async fn worker_identity(&self) -> TalosResult<DesktopWorkerIdentityResponse> {
        Ok(DesktopWorkerIdentityResponse {
            system_info: self.execution.system_info().clone(),
            node_id: Some(self.host.local_computer_id().await?),
            control_plane_endpoint: Some(self.config.cloud.agent_base_url.clone()),
            control_plane_trusted_ca_pem: crate::desktop_worker::control_plane_trusted_ca_pem(
                &self.config.cloud,
            )?,
        })
    }
}

#[async_trait]
impl AppServerApplication for DesktopApplication {
    fn prepare_request(
        self: Arc<Self>,
        actor: Actor,
        request: ClientRequest,
    ) -> futures_util::future::BoxFuture<'static, ApplicationResult<ApplicationResponse>> {
        match request.params {
            ClientRequestParams::DesktopStreamOpen(params) => {
                let viewer = self
                    .media
                    .reserve(&actor, params.stream_id)
                    .map_err(project_error);
                Box::pin(async move {
                    self.open_viewer(&actor, params.ticket, viewer?)
                        .await
                        .map_err(project_error)?;
                    Ok(ApplicationResponse {
                        body: serde_json::Value::Null,
                        started_turn: None,
                    })
                })
            }
            ClientRequestParams::DesktopStreamSend(params) => {
                media_response(self.media.send(&actor, params))
            }
            ClientRequestParams::DesktopStreamClose(params) => {
                media_response(self.media.close(&actor, params))
            }
            _ => Box::pin(async move { self.dispatch(&actor, request).await }),
        }
    }

    fn close_connection(&self) {
        self.media.close_all();
    }

    fn subscribe_worker_failures(
        &self,
    ) -> Option<tokio::sync::watch::Receiver<Option<talos_error::ApiError>>> {
        Some(self.worker_failures.subscribe())
    }

    async fn dispatch(
        &self,
        actor: &Actor,
        mut request: ClientRequest,
    ) -> ApplicationResult<ApplicationResponse> {
        if let Some(call) = CloudCall::for_request(actor, &request, &self.host)
            .await
            .map_err(project_error)?
        {
            let cloud = self.cloud().await.map_err(project_error)?;
            let body = cloud.send(actor, call).await.map_err(project_error)?;
            let body = if matches!(request.params, ClientRequestParams::DesktopOpen(_)) {
                let mut grant: talos_types::DesktopViewGrant = serde_json::from_value(body)
                    .map_err(|error| {
                        project_error(TalosError::internal_with_source(
                            "The Computer Server returned an invalid desktop grant.",
                            error,
                        ))
                    })?;
                // Keep redemption at its issuer; no remote ticket belongs to this host.
                grant.ticket.insert_str(0, SERVER_TICKET);
                value(grant).map_err(project_error)?
            } else {
                body
            };
            return Ok(ApplicationResponse {
                body,
                started_turn: None,
            });
        }
        request.computer_id = None;
        if let ClientRequestParams::Browser(params) = &request.params {
            if matches!(params.operation, talos_types::BrowserOperation::OpenLocal) {
                let local_node = self.host.local_computer_id().await.map_err(project_error)?;
                if params.node_id.as_deref() != Some(local_node.as_str()) {
                    return Err(project_error(TalosError::localized(
                        talos_error::ErrorLocalization::BrowserCapabilityUnavailable {
                            operation: talos_error::BrowserCapabilityOperation::OpenLocal,
                            reason: talos_error::BrowserCapabilityReason::ClientMismatch,
                        },
                    )));
                }
                // Verify the same local Worker through the regular actor-scoped Service read.
                self.local
                    .dispatch(
                        actor,
                        ClientRequest {
                            computer_id: None,
                            method: talos_app_protocol::ClientMethod::Browser,
                            params: ClientRequestParams::Browser(talos_types::BrowserRequest {
                                node_id: Some("embedded".into()),
                                operation: talos_types::BrowserOperation::Read,
                            }),
                        },
                    )
                    .await?;
                let snapshot = self
                    .execution
                    .browser()
                    .operate(
                        actor.user_id.clone(),
                        talos_types::BrowserOperation::OpenLocal,
                    )
                    .await
                    .map_err(project_error)?;
                return Ok(ApplicationResponse {
                    body: value(snapshot).map_err(project_error)?,
                    started_turn: None,
                });
            }
        }
        let local_node = self.host.local_computer_id().await.map_err(project_error)?;
        request
            .params
            .bind_computer_target_from_alias("embedded", Some(local_node.as_str()))
            .map_err(project_error)?;
        let host_method = matches!(
            request.params,
            ClientRequestParams::DesktopStreamOpen(_)
                | ClientRequestParams::DesktopStreamSend(_)
                | ClientRequestParams::DesktopStreamClose(_)
                | ClientRequestParams::DesktopWorkerIdentity(_)
                | ClientRequestParams::DesktopWorkerEnroll(_)
        );
        if !host_method {
            if matches!(
                request.params,
                ClientRequestParams::AuthLogout(_) | ClientRequestParams::AuthSessionClear(_)
            ) {
                let _media_suspension = self.media.suspend();
                // Enrollment may hold the Worker lock while G is unavailable.
                // Cancel its account owner before taking that lock for logout.
                let account = if matches!(request.params, ClientRequestParams::AuthSessionClear(_))
                {
                    self.account
                        .read_auth_session(actor, Default::default())
                        .map_err(project_error)?
                        .session
                        .map(|session| Actor::regular(session.user.user_id))
                } else {
                    Some(actor.clone())
                };
                if let Some(account) = account {
                    self.service
                        .suspend_account_host(&account)
                        .await
                        .map_err(project_error)?;
                }
                // Keep explicit enrollment out until the account is cleared.
                // Shared Sync can acquire the Worker lock under its own lifecycle.
                let _account_change = self.account_change.lock().await;
                let browser = self.execution.browser().reset_account(&actor.user_id).await;
                let cleanup = self.stop_registration().await;
                let cleanup = browser.and(cleanup);
                let result = self.local.dispatch(actor, request).await;
                cleanup.map_err(project_error)?;
                return result;
            }
            return self.local.dispatch(actor, request).await;
        }
        self.dispatch_host(actor, request)
            .await
            .map(|body| ApplicationResponse {
                body,
                started_turn: None,
            })
            .map_err(project_error)
    }

    async fn create_session(
        &self,
        actor: &Actor,
        source: talos_types::talos::SessionSource,
        request: talos_agent_api::SessionCreateRequest,
    ) -> ApplicationResult<ApplicationResponse> {
        let mut routed = ClientRequest {
            computer_id: None,
            method: talos_app_protocol::ClientMethod::SessionCreate,
            params: ClientRequestParams::SessionCreate(request.clone()),
        };
        if let Some(call) = CloudCall::for_request(actor, &routed, &self.host)
            .await
            .map_err(project_error)?
        {
            return Ok(ApplicationResponse {
                body: self
                    .cloud()
                    .await
                    .map_err(project_error)?
                    .send(actor, call)
                    .await
                    .map_err(project_error)?,
                started_turn: None,
            });
        }
        let local_node = self.host.local_computer_id().await.map_err(project_error)?;
        routed
            .params
            .bind_computer_target_from_alias("embedded", Some(local_node.as_str()))
            .map_err(project_error)?;
        let ClientRequestParams::SessionCreate(request) = routed.params else {
            return Err(project_error(TalosError::internal(
                "Session creation routing lost its typed request.",
            )));
        };
        self.local.create_session(actor, source, request).await
    }

    async fn start_turn(
        &self,
        actor: &Actor,
        source: talos_types::talos::SessionSource,
        request: StartTurnRequest,
    ) -> ApplicationResult<ApplicationResponse> {
        let mut routed = ClientRequest {
            computer_id: None,
            method: talos_app_protocol::ClientMethod::TurnStart,
            params: ClientRequestParams::TurnStart(request.clone()),
        };
        if let Some(call) = CloudCall::for_request(actor, &routed, &self.host)
            .await
            .map_err(project_error)?
        {
            return Ok(ApplicationResponse {
                body: self
                    .cloud()
                    .await
                    .map_err(project_error)?
                    .send(actor, call)
                    .await
                    .map_err(project_error)?,
                started_turn: None,
            });
        }
        let local_node = self.host.local_computer_id().await.map_err(project_error)?;
        routed
            .params
            .bind_computer_target_from_alias("embedded", Some(local_node.as_str()))
            .map_err(project_error)?;
        let ClientRequestParams::TurnStart(request) = routed.params else {
            return Err(project_error(TalosError::internal(
                "Turn routing lost its typed request.",
            )));
        };
        self.local.start_turn(actor, source, request).await
    }

    async fn subscribe_timeline_events(
        &self,
        actor: &Actor,
        params: SubscribeTimelineRequest,
    ) -> ApplicationResult<TimelineSubscription> {
        self.local.subscribe_timeline_events(actor, params).await
    }

    async fn subscribe_scoped_timeline_events(
        &self,
        actor: &Actor,
        params: SubscribeTimelineRequest,
        computer_id: Option<String>,
    ) -> ApplicationResult<TimelineSubscription> {
        let Some(target) = computer_id.filter(|target| target != "embedded") else {
            return self.local.subscribe_timeline_events(actor, params).await;
        };
        if target == self.host.local_computer_id().await.map_err(project_error)? {
            return self.local.subscribe_timeline_events(actor, params).await;
        }
        use talos_sdk::GatewayClient;
        let token = actor.access_token.clone().ok_or_else(|| {
            project_error(TalosError::new(
                ErrorCode::Unauthenticated,
                "Sign in to view a remote Computer.",
            ))
        })?;
        let ca = talos_service::read_worker_trusted_ca(
            self.config.cloud.agent_trusted_ca_file.as_deref(),
        )
        .map_err(project_error)?;
        let mut client = talos_sdk::AppServerClient::connect_product_http(
            &self.config.cloud.agent_base_url,
            token,
            target,
            ca.as_deref(),
        )
        .map_err(project_error)?;
        let mut subscription = client
            .open_timeline_stream(params)
            .await
            .map_err(project_error)?;
        let (sender, events) = tokio::sync::mpsc::channel(256);
        tokio::spawn(async move {
            let mut timeline = subscription.stream.into_inner();
            loop {
                let event = tokio::select! {
                    _ = sender.closed() => break,
                    event = timeline.recv() => match event { Some(event) => talos_service::TimelineSubscriptionMessage::Event(Box::new(event)), None => break },
                    change = subscription.message_queue_changes.recv() => match change { Some(change) => talos_service::TimelineSubscriptionMessage::MessageQueueChanged(change), None => break },
                    change = subscription.automation_changes.recv() => match change { Some(change) => talos_service::TimelineSubscriptionMessage::AutomationChanged(change), None => break },
                };
                if sender.send(event).await.is_err() {
                    break;
                }
            }
            if let Err(error) = client.shutdown().await {
                talos_logging::report_error(&error);
            }
        });
        Ok(TimelineSubscription {
            subscription_id: subscription.response.subscription_id,
            session_id: subscription.response.session_id,
            high_water_mark_event_id: None,
            replay: talos_agent_api::TimelineReplay {
                events: Vec::new(),
                high_water_mark_event_id: None,
                next_cursor: None,
                last_event_seq: 0,
                cursor_status: talos_agent_api::TimelineCursorStatus::FromBeginning,
            },
            events,
            has_live_turn: true,
        })
    }

    async fn cancel_active_turn(
        &self,
        actor: &Actor,
        session_id: &str,
        turn_id: &str,
    ) -> ApplicationResult<()> {
        self.local
            .cancel_active_turn(actor, session_id, turn_id)
            .await
    }

    async fn drain_background_tasks(&self, timeout: Duration) -> TalosResult<()> {
        self.host.shutdown_refreshes().await;
        self.media.close_all();
        self.stop_registration().await?;
        self.local.drain_background_tasks(timeout).await
    }
}

fn media_response(
    result: TalosResult<()>,
) -> futures_util::future::BoxFuture<'static, ApplicationResult<ApplicationResponse>> {
    Box::pin(async move {
        result.map_err(project_error)?;
        Ok(ApplicationResponse {
            body: serde_json::Value::Null,
            started_turn: None,
        })
    })
}

fn value<T: Serialize>(value: T) -> TalosResult<serde_json::Value> {
    serde_json::to_value(value).map_err(|error| {
        TalosError::internal_with_source(
            "Serialize Desktop host response; technical details were withheld.",
            error,
        )
    })
}

fn project_error(error: TalosError) -> talos_error::ApiError {
    talos_logging::report_error(&error);
    error.to_api_error()
}
