use std::future::Future;

use async_trait::async_trait;
use bytes::Bytes;
use talos_error::{TalosError, TalosResult};
use talos_sdk::{
    AgentTurnRef, AuthSessionReadRequest, AuthSessionReadResponse, FileUploadRequest,
    FileUploadResponse, GatewayClient as SdkGatewayClient, InterruptTurnRequest, MessageQueue,
    MessageQueueAddRequest, MessageQueueChangedNotification, MessageQueueDeleteRequest,
    MessageQueueListRequest, MessageQueueReorderRequest, MessageQueueStartRequest,
    MessageQueueUpdateRequest, ModelListRequest, ModelListResponse, ModelSelection,
    RecoverTimelineRequest, RecoverTimelineResponse, SessionActiveTurnRequest, SessionClearRequest,
    SessionCloseRequest, SessionCompactRequest, SessionConf, SessionGetRequest,
    SessionHistoryRequest, SessionHistoryResponse, SessionInfo, SessionListRequest,
    SessionPatchRequest, SkillSuggestion, SkillsSuggestRequest, StartTurnRequest,
    StartTurnResponse, SubmitTurnInputRequest, SubmitTurnInputResponse, SubscribeTimelineRequest,
    TimelineActiveTurn, TimelineEvent, UserPermissionMode,
};
use talos_sdk_embedded::EmbeddedServerClient;
use tokio::sync::mpsc;
use tokio::sync::{Mutex, MutexGuard};

/// Receives queue invalidations and product notices on the shared Session stream.
///
/// Dropping the subscription stops the TUI-side forwarding task. Queue state
/// remains owned by the server and must be read through `list_message_queue`.
pub struct SessionSubscription {
    receiver: mpsc::Receiver<SessionEvent>,
    forward_task: Option<tokio::task::JoinHandle<()>>,
    pub(crate) rendered_event_seq: i64,
    pub(crate) turn_change_seq: i64,
    pub(crate) terminal_seq: i64,
    pub(crate) pending_cursor: Option<(i64, String)>,
}

/// Session-scoped UI signals; canonical Turn execution keeps its existing owner.
pub(crate) enum SessionEvent {
    TurnChanged {
        terminal: bool,
        event_seq: i64,
        event_id: String,
    },
    QueueChanged(MessageQueueChangedNotification),
    AutomationChanged(talos_sdk::AutomationChangedNotification),
    Notice {
        event_id: String,
        event_seq: i64,
        notice: Box<talos_sdk::TimelineSystemNotice>,
    },
}

impl SessionSubscription {
    pub(crate) fn new(
        receiver: mpsc::Receiver<SessionEvent>,
        forward_task: Option<tokio::task::JoinHandle<()>>,
    ) -> Self {
        Self {
            receiver,
            forward_task,
            rendered_event_seq: 0,
            turn_change_seq: 0,
            terminal_seq: 0,
            pending_cursor: None,
        }
    }

    /// Wait for an existing Session invalidation without exposing a second
    /// event protocol. False means the forwarding stream has closed.
    pub async fn wait_for_change(&mut self) -> bool {
        self.receiver.recv().await.is_some()
    }

    pub(crate) fn try_recv(&mut self) -> Result<SessionEvent, mpsc::error::TryRecvError> {
        self.receiver.try_recv()
    }
}

impl Drop for SessionSubscription {
    fn drop(&mut self) {
        if let Some(task) = self.forward_task.take() {
            task.abort();
        }
    }
}

#[async_trait]
pub trait GatewayClient: Send + Sync {
    async fn session_automation(
        &self,
        request: talos_sdk::SessionAutomationReadRequest,
    ) -> TalosResult<talos_sdk::SessionAutomationSnapshot>;
    async fn execute_automation(
        &self,
        request: talos_sdk::AutomationRequest,
    ) -> TalosResult<talos_sdk::AutomationControlResult>;
    async fn list_automation(
        &self,
        request: talos_sdk::AutomationListRequest,
    ) -> TalosResult<talos_sdk::AutomationListResponse>;
    async fn automation_command_catalog(
        &self,
        request: talos_sdk::AutomationCommandCatalogRequest,
    ) -> TalosResult<talos_sdk::AutomationCommandCatalogResponse>;
    async fn resolve_automation_command(
        &self,
        request: talos_sdk::AutomationCommandResolveRequest,
    ) -> TalosResult<talos_sdk::AutomationCommandResolveResponse>;
    async fn list_builtin_jobs(
        &self,
        request: talos_sdk::BuiltinJobListRequest,
    ) -> TalosResult<talos_sdk::BuiltinJobListResponse>;
    async fn control_builtin_job(
        &self,
        request: talos_sdk::BuiltinJobControlRequest,
    ) -> TalosResult<talos_sdk::BuiltinJobInfo>;
    async fn list_skills(
        &self,
        request: talos_sdk::SkillsListRequest,
    ) -> TalosResult<talos_sdk::SkillsListResponse>;
    async fn list_models(&self, request: ModelListRequest) -> TalosResult<ModelListResponse>;
    async fn read_auth_session(&self) -> TalosResult<AuthSessionReadResponse>;
    async fn suggest_skills(&self, query: &str) -> TalosResult<Vec<SkillSuggestion>>;
    /// Uploads one composer attachment and returns its stable file metadata.
    async fn upload_file(
        &self,
        request: FileUploadRequest,
        data: Bytes,
    ) -> TalosResult<FileUploadResponse>;
    async fn list_sessions(&self) -> TalosResult<Vec<SessionInfo>>;
    async fn get_session(&self, session_id: &str) -> TalosResult<SessionInfo>;
    async fn close_session(&self, session_id: &str) -> TalosResult<()>;
    async fn cancel_active_turn(&self, session_id: &str, turn_id: &str) -> TalosResult<()>;
    /// Adds one message to the server-owned Session queue.
    async fn add_queued_message(
        &self,
        request: MessageQueueAddRequest,
    ) -> TalosResult<MessageQueue>;
    /// Reads the complete server-owned Session queue.
    async fn list_message_queue(
        &self,
        request: MessageQueueListRequest,
    ) -> TalosResult<MessageQueue>;
    /// Replaces one waiting message without changing its identity or position.
    async fn update_queued_message(
        &self,
        request: MessageQueueUpdateRequest,
    ) -> TalosResult<MessageQueue>;
    /// Deletes one waiting message by server-assigned ID.
    async fn delete_queued_message(
        &self,
        request: MessageQueueDeleteRequest,
    ) -> TalosResult<MessageQueue>;
    /// Applies a complete ordered permutation of current message IDs.
    async fn reorder_message_queue(
        &self,
        request: MessageQueueReorderRequest,
    ) -> TalosResult<MessageQueue>;
    /// Starts the queue head or one explicitly selected waiting message.
    async fn start_queued_message(
        &self,
        request: MessageQueueStartRequest,
    ) -> TalosResult<StartTurnResponse>;
    /// Delivers typed input to one exact running or waiting Turn.
    async fn submit_turn_input(
        &self,
        request: SubmitTurnInputRequest,
    ) -> TalosResult<SubmitTurnInputResponse>;
    /// Reuses the persistent Session event stream for queue invalidations.
    async fn subscribe_session_events(
        &self,
        session_id: &str,
        since_event_id: Option<String>,
    ) -> TalosResult<SessionSubscription>;
    async fn update_session_model_selection(
        &self,
        session_id: &str,
        model_selection: &ModelSelection,
    ) -> TalosResult<SessionInfo>;
    async fn update_session_permission_mode(
        &self,
        session_id: &str,
        mode: Option<UserPermissionMode>,
    ) -> TalosResult<SessionInfo>;
    async fn compact_session(&self, session_id: &str) -> TalosResult<SessionInfo>;
    async fn clear_session(&self, session_id: &str) -> TalosResult<SessionInfo>;
    async fn get_session_history(&self, session_id: &str) -> TalosResult<SessionHistoryResponse>;
    async fn get_active_turn(&self, session_id: &str) -> TalosResult<Option<TimelineActiveTurn>>;
    async fn start_turn(&self, request: StartTurnRequest) -> TalosResult<String>;
    /// Resolve the active Turn only when admission did not supply a target.
    async fn observe_turn(
        &self,
        session_id: &str,
        turn_id: Option<String>,
        since_event_id: Option<String>,
    ) -> TalosResult<talos_sdk::TimelineEventStream>;
    async fn subscribe_session_timeline(
        &self,
        session_id: &str,
        since_event_id: Option<String>,
    ) -> TalosResult<mpsc::Receiver<TimelineEvent>>;
    async fn recover_timeline(
        &self,
        session_id: &str,
        after_event_id: Option<String>,
    ) -> TalosResult<RecoverTimelineResponse>;
    async fn start_swarm(
        &self,
        request: talos_sdk::SwarmStartRequest,
    ) -> TalosResult<talos_sdk::SwarmStartResponse>;
    async fn confirm_swarm(
        &self,
        request: talos_sdk::SwarmConfirmRequest,
    ) -> TalosResult<talos_sdk::SwarmConfirmResponse>;
    async fn list_session_swarms(
        &self,
        request: talos_sdk::SwarmListRequest,
    ) -> TalosResult<talos_sdk::SwarmListResponse>;
    async fn get_swarm(
        &self,
        request: talos_sdk::SwarmGetRequest,
    ) -> TalosResult<talos_sdk::SwarmGetResponse>;
    async fn list_swarm_board(
        &self,
        request: talos_sdk::SwarmBoardListRequest,
    ) -> TalosResult<talos_sdk::SwarmBoardListResponse>;
    async fn message_swarm_member(
        &self,
        request: talos_sdk::SwarmMessageMemberRequest,
    ) -> TalosResult<talos_sdk::SwarmMessageMemberResponse>;
    async fn switch_swarm_member_model(
        &self,
        request: talos_sdk::SwarmMemberModelRequest,
    ) -> TalosResult<talos_sdk::SwarmMemberModelResponse>;
    async fn cancel_swarm(
        &self,
        request: talos_sdk::SwarmCancelRequest,
    ) -> TalosResult<talos_sdk::SwarmCancelResponse>;
    async fn resume_swarm(
        &self,
        request: talos_sdk::SwarmResumeRequest,
    ) -> TalosResult<talos_sdk::SwarmResumeResponse>;
    /// Shut down the gateway client. After this call, the client must not be reused.
    async fn shutdown(&self) -> TalosResult<()>;
}

// The terminal also supports callers that supply a mutable SDK transport.
enum SdkRequest<'a, C> {
    Locked(MutexGuard<'a, C>),
    Independent(C),
}

impl<C: SdkGatewayClient> SdkRequest<'_, C> {
    fn client(&mut self) -> &mut C {
        match self {
            Self::Locked(guard) => guard,
            Self::Independent(client) => client,
        }
    }

    async fn patch_session(mut self, request: SessionPatchRequest) -> TalosResult<SessionInfo> {
        self.client()
            .patch_session(request)
            .await
            .map(|response| response.session)
    }

    // Keep the original request handle across active-turn lookup
    // and subscription. Session-wide subscriptions outlive individual Turns.
    async fn timeline_stream(
        mut self,
        session_id: String,
        turn_id: Option<String>,
        since_event_id: Option<String>,
    ) -> TalosResult<talos_sdk::TimelineEventStream> {
        let subscription = self
            .client()
            .open_timeline_stream(SubscribeTimelineRequest {
                session_id,
                close_on_terminal: Some(turn_id.is_some()),
                turn_id,
                since_event_id,
                replay_limit: Some(256),
                close_when_idle: Some(false),
            })
            .await?;
        Ok(subscription.stream)
    }
}

trait SdkRequestSource: Send + Sync {
    type Client: SdkGatewayClient + Send;

    fn request(&self) -> impl Future<Output = SdkRequest<'_, Self::Client>> + Send;
}

impl<C: SdkGatewayClient + Send> SdkRequestSource for Mutex<C> {
    type Client = C;

    async fn request(&self) -> SdkRequest<'_, C> {
        SdkRequest::Locked(self.lock().await)
    }
}

impl SdkRequestSource for EmbeddedServerClient {
    type Client = Self;

    async fn request(&self) -> SdkRequest<'_, Self> {
        SdkRequest::Independent(self.request_handle())
    }
}

#[async_trait]
impl<C: SdkRequestSource> GatewayClient for C {
    async fn session_automation(
        &self,
        request: talos_sdk::SessionAutomationReadRequest,
    ) -> TalosResult<talos_sdk::SessionAutomationSnapshot> {
        let mut client = self.request().await;
        SdkGatewayClient::session_automation(client.client(), request).await
    }
    async fn execute_automation(
        &self,
        request: talos_sdk::AutomationRequest,
    ) -> TalosResult<talos_sdk::AutomationControlResult> {
        let mut client = self.request().await;
        SdkGatewayClient::execute_automation(client.client(), request).await
    }
    async fn list_automation(
        &self,
        request: talos_sdk::AutomationListRequest,
    ) -> TalosResult<talos_sdk::AutomationListResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::list_automation(client.client(), request).await
    }
    async fn automation_command_catalog(
        &self,
        request: talos_sdk::AutomationCommandCatalogRequest,
    ) -> TalosResult<talos_sdk::AutomationCommandCatalogResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::automation_command_catalog(client.client(), request).await
    }
    async fn resolve_automation_command(
        &self,
        request: talos_sdk::AutomationCommandResolveRequest,
    ) -> TalosResult<talos_sdk::AutomationCommandResolveResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::resolve_automation_command(client.client(), request).await
    }
    async fn list_builtin_jobs(
        &self,
        request: talos_sdk::BuiltinJobListRequest,
    ) -> TalosResult<talos_sdk::BuiltinJobListResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::list_builtin_jobs(client.client(), request).await
    }
    async fn control_builtin_job(
        &self,
        request: talos_sdk::BuiltinJobControlRequest,
    ) -> TalosResult<talos_sdk::BuiltinJobInfo> {
        let mut client = self.request().await;
        SdkGatewayClient::control_builtin_job(client.client(), request).await
    }
    async fn list_skills(
        &self,
        request: talos_sdk::SkillsListRequest,
    ) -> TalosResult<talos_sdk::SkillsListResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::list_skills(client.client(), request).await
    }
    async fn list_models(&self, request: ModelListRequest) -> TalosResult<ModelListResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::list_models(client.client(), request).await
    }

    async fn read_auth_session(&self) -> TalosResult<AuthSessionReadResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::read_auth_session(client.client(), AuthSessionReadRequest {}).await
    }

    async fn suggest_skills(&self, query: &str) -> TalosResult<Vec<SkillSuggestion>> {
        let mut client = self.request().await;
        SdkGatewayClient::suggest_skills(
            client.client(),
            SkillsSuggestRequest {
                node_id: None,
                query: query.to_string(),
                limit: Some(8),
            },
        )
        .await
        .map(|response| response.data)
    }

    async fn upload_file(
        &self,
        request: FileUploadRequest,
        data: Bytes,
    ) -> TalosResult<FileUploadResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::upload_file(client.client(), request, data).await
    }

    async fn list_sessions(&self) -> TalosResult<Vec<SessionInfo>> {
        let mut client = self.request().await;
        SdkGatewayClient::list_sessions(
            client.client(),
            SessionListRequest {
                include_agent_identity: true,
                ..Default::default()
            },
        )
        .await
        .map(|response| {
            response
                .sessions
                .into_iter()
                .map(|entry| entry.session)
                .collect()
        })
    }

    async fn get_session(&self, session_id: &str) -> TalosResult<SessionInfo> {
        let mut client = self.request().await;
        SdkGatewayClient::get_session(
            client.client(),
            SessionGetRequest {
                session_id: session_id.to_string(),
                include_agent_identity: true,
            },
        )
        .await
        .map(|response| response.session)
    }

    async fn close_session(&self, session_id: &str) -> TalosResult<()> {
        let mut client = self.request().await;
        SdkGatewayClient::close_session(
            client.client(),
            SessionCloseRequest {
                session_id: session_id.to_string(),
            },
        )
        .await
        .map(|_| ())
    }

    async fn cancel_active_turn(&self, session_id: &str, turn_id: &str) -> TalosResult<()> {
        let mut client = self.request().await;
        SdkGatewayClient::interrupt_turn(
            client.client(),
            InterruptTurnRequest {
                identity: AgentTurnRef::new(session_id, turn_id),
            },
        )
        .await
        .map(|_| ())
    }

    async fn add_queued_message(
        &self,
        request: MessageQueueAddRequest,
    ) -> TalosResult<MessageQueue> {
        let mut client = self.request().await;
        SdkGatewayClient::add_queued_message(client.client(), request).await
    }

    async fn list_message_queue(
        &self,
        request: MessageQueueListRequest,
    ) -> TalosResult<MessageQueue> {
        let mut client = self.request().await;
        SdkGatewayClient::list_message_queue(client.client(), request).await
    }

    async fn update_queued_message(
        &self,
        request: MessageQueueUpdateRequest,
    ) -> TalosResult<MessageQueue> {
        let mut client = self.request().await;
        SdkGatewayClient::update_queued_message(client.client(), request).await
    }

    async fn delete_queued_message(
        &self,
        request: MessageQueueDeleteRequest,
    ) -> TalosResult<MessageQueue> {
        let mut client = self.request().await;
        SdkGatewayClient::delete_queued_message(client.client(), request).await
    }

    async fn reorder_message_queue(
        &self,
        request: MessageQueueReorderRequest,
    ) -> TalosResult<MessageQueue> {
        let mut client = self.request().await;
        SdkGatewayClient::reorder_message_queue(client.client(), request).await
    }

    async fn start_queued_message(
        &self,
        request: MessageQueueStartRequest,
    ) -> TalosResult<StartTurnResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::start_queued_message(client.client(), request).await
    }

    async fn submit_turn_input(
        &self,
        request: SubmitTurnInputRequest,
    ) -> TalosResult<SubmitTurnInputResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::submit_turn_input(client.client(), request).await
    }

    async fn subscribe_session_events(
        &self,
        session_id: &str,
        since_event_id: Option<String>,
    ) -> TalosResult<SessionSubscription> {
        let mut client = self.request().await;
        let subscription = SdkGatewayClient::open_timeline_stream(
            client.client(),
            SubscribeTimelineRequest {
                session_id: session_id.to_string(),
                turn_id: None,
                since_event_id,
                replay_limit: Some(256),
                close_when_idle: Some(false),
                close_on_terminal: Some(false),
            },
        )
        .await?;
        drop(client);

        let mut timeline = subscription.stream.into_inner();
        let mut changes = subscription.message_queue_changes;
        let mut automation = subscription.automation_changes;
        let (sender, receiver) = mpsc::channel(32);
        let forward_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    event = timeline.recv() => {
                        let Some(event) = event else { return; };
                        let signal = match event.event {
                            talos_sdk::TimelineEventPayload::SystemNotice(notice) => SessionEvent::Notice { event_id: event.event_id, event_seq: event.event_seq, notice: Box::new(notice) },
                            talos_sdk::TimelineEventPayload::Agent(agent)
                                if matches!(agent.payload, talos_sdk::AgentEventPayload::TurnStarted(_)) || agent.payload.is_terminal() =>
                                    SessionEvent::TurnChanged { event_id: event.event_id, event_seq: event.event_seq, terminal: agent.payload.is_terminal() },
                            _ => continue,
                        };
                        if sender.send(signal).await.is_err() { return; }
                    }
                    change = automation.recv() => {
                        let Some(change) = change else { return; };
                        if sender.send(SessionEvent::AutomationChanged(change)).await.is_err() { return; }
                    }
                    change = changes.recv() => {
                        let Some(change) = change else {
                            return;
                        };
                        if sender.send(SessionEvent::QueueChanged(change)).await.is_err() {
                            return;
                        }
                    }
                }
            }
        });
        Ok(SessionSubscription::new(receiver, Some(forward_task)))
    }

    async fn update_session_model_selection(
        &self,
        session_id: &str,
        model_selection: &ModelSelection,
    ) -> TalosResult<SessionInfo> {
        self.request()
            .await
            .patch_session(SessionPatchRequest {
                session_id: session_id.to_owned(),
                conf: Some(SessionConf {
                    model_selection: Some(model_selection.clone()),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .await
    }

    async fn update_session_permission_mode(
        &self,
        session_id: &str,
        mode: Option<UserPermissionMode>,
    ) -> TalosResult<SessionInfo> {
        self.request()
            .await
            .patch_session(SessionPatchRequest {
                session_id: session_id.to_owned(),
                reset_permission_mode: mode.is_none(),
                conf: mode.map(|mode| SessionConf {
                    user_permission_mode: Some(mode),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .await
    }

    async fn compact_session(&self, session_id: &str) -> TalosResult<SessionInfo> {
        let mut client = self.request().await;
        SdkGatewayClient::compact_session(
            client.client(),
            SessionCompactRequest {
                session_id: session_id.to_string(),
            },
        )
        .await
        .map(|response| response.session)
    }

    async fn clear_session(&self, session_id: &str) -> TalosResult<SessionInfo> {
        let mut client = self.request().await;
        SdkGatewayClient::clear_session(
            client.client(),
            SessionClearRequest {
                session_id: session_id.to_string(),
            },
        )
        .await
        .map(|response| response.session)
    }

    async fn get_session_history(&self, session_id: &str) -> TalosResult<SessionHistoryResponse> {
        let mut client = self.request().await;
        // Keep the bounded transcript at the current tail even for long Sessions.
        let mut history = SdkGatewayClient::get_session_history(
            client.client(),
            SessionHistoryRequest {
                sort: Some(talos_sdk::SessionHistorySort::Desc),
                session_id: session_id.to_string(),
                cursor: None,
                limit: Some(1000),
            },
        )
        .await?;
        history.data.reverse();
        Ok(history)
    }

    async fn get_active_turn(&self, session_id: &str) -> TalosResult<Option<TimelineActiveTurn>> {
        let mut client = self.request().await;
        SdkGatewayClient::get_active_turn(
            client.client(),
            SessionActiveTurnRequest {
                session_id: session_id.to_string(),
            },
        )
        .await
        .map(|response| response.active_turn.map(|snapshot| snapshot.active_turn))
    }

    async fn start_turn(&self, request: StartTurnRequest) -> TalosResult<String> {
        Ok(self
            .request()
            .await
            .client()
            .start_turn(request)
            .await?
            .turn_id)
    }

    async fn observe_turn(
        &self,
        session_id: &str,
        turn_id: Option<String>,
        since_event_id: Option<String>,
    ) -> TalosResult<talos_sdk::TimelineEventStream> {
        let mut client = self.request().await;
        let turn_id = match turn_id {
            Some(id) => id,
            None => {
                client
                    .client()
                    .get_active_turn(SessionActiveTurnRequest {
                        session_id: session_id.to_string(),
                    })
                    .await?
                    .active_turn
                    .ok_or_else(|| {
                        TalosError::new(
                            talos_error::ErrorCode::Conflict,
                            "No active turn stream is available for this session.".to_string(),
                        )
                    })?
                    .active_turn
                    .identity
                    .turn_id
            }
        };
        client
            .timeline_stream(session_id.into(), Some(turn_id), since_event_id)
            .await
    }

    async fn subscribe_session_timeline(
        &self,
        session_id: &str,
        since_event_id: Option<String>,
    ) -> TalosResult<mpsc::Receiver<TimelineEvent>> {
        self.request()
            .await
            .timeline_stream(session_id.into(), None, since_event_id)
            .await
            .map(talos_sdk::TimelineEventStream::into_inner)
    }

    async fn recover_timeline(
        &self,
        session_id: &str,
        after_event_id: Option<String>,
    ) -> TalosResult<RecoverTimelineResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::recover_timeline(
            client.client(),
            RecoverTimelineRequest {
                session_id: session_id.to_string(),
                after_event_id,
                replay_limit: Some(256),
            },
        )
        .await
    }

    async fn start_swarm(
        &self,
        request: talos_sdk::SwarmStartRequest,
    ) -> TalosResult<talos_sdk::SwarmStartResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::start_swarm(client.client(), request).await
    }
    async fn confirm_swarm(
        &self,
        request: talos_sdk::SwarmConfirmRequest,
    ) -> TalosResult<talos_sdk::SwarmConfirmResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::confirm_swarm(client.client(), request).await
    }
    async fn list_session_swarms(
        &self,
        request: talos_sdk::SwarmListRequest,
    ) -> TalosResult<talos_sdk::SwarmListResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::list_session_swarms(client.client(), request).await
    }
    async fn get_swarm(
        &self,
        request: talos_sdk::SwarmGetRequest,
    ) -> TalosResult<talos_sdk::SwarmGetResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::get_swarm(client.client(), request).await
    }
    async fn list_swarm_board(
        &self,
        request: talos_sdk::SwarmBoardListRequest,
    ) -> TalosResult<talos_sdk::SwarmBoardListResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::list_swarm_board(client.client(), request).await
    }
    async fn message_swarm_member(
        &self,
        request: talos_sdk::SwarmMessageMemberRequest,
    ) -> TalosResult<talos_sdk::SwarmMessageMemberResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::message_swarm_member(client.client(), request).await
    }
    async fn switch_swarm_member_model(
        &self,
        request: talos_sdk::SwarmMemberModelRequest,
    ) -> TalosResult<talos_sdk::SwarmMemberModelResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::switch_swarm_member_model(client.client(), request).await
    }
    async fn cancel_swarm(
        &self,
        request: talos_sdk::SwarmCancelRequest,
    ) -> TalosResult<talos_sdk::SwarmCancelResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::cancel_swarm(client.client(), request).await
    }
    async fn resume_swarm(
        &self,
        request: talos_sdk::SwarmResumeRequest,
    ) -> TalosResult<talos_sdk::SwarmResumeResponse> {
        let mut client = self.request().await;
        SdkGatewayClient::resume_swarm(client.client(), request).await
    }

    async fn shutdown(&self) -> TalosResult<()> {
        let mut client = self.request().await;
        SdkGatewayClient::shutdown(client.client()).await
    }
}
