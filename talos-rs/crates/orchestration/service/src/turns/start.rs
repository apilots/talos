use super::{
    admission_conflict, start_turn_hash, validate_user_input, PlacementAccepted,
    PreparedTurnSubmission, StartTurnPatch, TurnService, TurnSubmission,
};
use crate::sessions::CreateSessionRequest;
use crate::{Actor, ServiceResult, TalosService};
use agent_protocol::{AgentRunIntent, AgentRunParams};
use talos_agent_api::AgentTurnRef;
use talos_error::{TalosError, TalosResult};
use talos_store::session::SessionRecord;
use talos_types::{
    OptionalCurrentDirectoryPatch, SessionConfigOverridePolicy, SessionPatch, StartTurnRequest,
    StartTurnResponse, TurnCommandStatus,
};
use {tracing::error, uuid::Uuid};

impl TalosService {
    pub async fn start_turn(
        &self,
        actor: &Actor,
        source: talos_types::talos::SessionSource,
        request: StartTurnRequest,
        idempotency_key: Option<String>,
    ) -> ServiceResult<StartTurnResponse> {
        self.submit_start_turn(actor, source, request, idempotency_key)
            .await
    }

    async fn submit_start_turn(
        &self,
        actor: &Actor,
        source: talos_types::talos::SessionSource,
        mut request: StartTurnRequest,
        idempotency_key: Option<String>,
    ) -> ServiceResult<StartTurnResponse> {
        TurnService::validate_start_turn_request(&request)?;
        if idempotency_key
            .as_deref()
            .is_some_and(|k| k.trim().is_empty())
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Idempotency-Key must not be empty",
            ));
        }
        if let Some(node) = request.node_id.take() {
            request.node_id = Some(self.connect_selected_computer(actor, &node).await?);
        }
        let session_id = request.session_id.clone();
        let existing_session = match self.access.load_session_binding(actor, &session_id).await {
            Ok(session) => {
                Self::validate_turn_binding(&session, &request)?;
                if let Some(agent_id) = session.bound_agent_id.as_deref() {
                    self.ensure_active_agent_conversation(
                        actor,
                        agent_id,
                        &session.id,
                        session.provider_kind,
                    )
                    .await?;
                }
                Some(session)
            }
            Err(error) if error.is_code(talos_error::ErrorCode::ResourceNotFound) => None,
            Err(error) => return Err(error),
        };
        let (resolved_provider_kind, resolved_bound_agent_id) = match &existing_session {
            Some(session) => (session.provider_kind, session.bound_agent_id.clone()),
            None => {
                self.resolve_new_session_ownership(
                    actor,
                    &session_id,
                    request.provider_kind,
                    request.node_id.as_deref(),
                    request.project_id.as_deref(),
                    request.current_directory.as_ref(),
                )
                .await?
            }
        };
        let prepared = self.turns.prepare_start_turn(
            &request,
            resolved_provider_kind,
            resolved_bound_agent_id.as_deref(),
            idempotency_key.as_deref(),
        )?;
        let _ownership = self.turns.pin_session(&session_id)?;
        let (session, creating_session) = match existing_session {
            Some(session) => (session, false),
            None => {
                let created = self
                    .create_session_record(
                        actor,
                        CreateSessionRequest {
                            provider_kind: request.provider_kind,
                            node_id: request.node_id.clone(),
                            session_id: session_id.clone(),
                            source,
                            model_selection: request.model_selection.clone(),
                            user_permission_mode: request.user_permission_mode,
                            project_id: request.project_id.clone(),
                            current_directory: request.current_directory.clone(),
                        },
                    )
                    .await;
                match created {
                    Err(error)
                        if prepared.command.is_some()
                            && error.is_code(talos_error::ErrorCode::AlreadyExists) =>
                    {
                        let session = self.access.load_session_binding(actor, &session_id).await?;
                        Self::validate_turn_binding(&session, &request)?;
                        if let Some(agent_id) = session.bound_agent_id.as_deref() {
                            self.ensure_active_agent_conversation(
                                actor,
                                agent_id,
                                &session.id,
                                session.provider_kind,
                            )
                            .await?;
                        }
                        (session, false)
                    }
                    result => (result?, true),
                }
            }
        };
        let apply_patch = if creating_session {
            false
        } else {
            self.connect_selected_computer(actor, talos_types::LOCAL_COMPUTER_ID)
                .await?;
            if let Some(reply) = self.turns.replay_start_turn(&session, &prepared).await? {
                return Ok(reply);
            }
            true
        };
        let start_patch = apply_patch.then(|| StartTurnPatch {
            model_selection: request.model_selection.clone(),
            user_permission_mode: request.user_permission_mode,
            current_directory: request.current_directory.clone(),
        });
        // The routing record omits settings. Compare against a hydrated snapshot so
        // a rejected placement cannot cause a spurious automation binding refresh.
        let session = if apply_patch {
            self.sessions.resolve_settings(session).await?
        } else {
            session
        };
        let prev_conf = session.conf.clone();
        let prev_dir = session.current_directory.clone();
        let (normalized_input, before_commit) = self
            .prepare_automation_turn_hook(&session, request.input)
            .await?;
        request.input = normalized_input;
        let result = Box::pin(self.turns.submit_start_turn_inner(
            session,
            request,
            prepared,
            start_patch,
            before_commit,
        ))
        .await;
        if result.is_err() && apply_patch {
            if let Ok(Some(current)) = self.sessions.load_record(&session_id).await {
                if current.conf != prev_conf || current.current_directory != prev_dir {
                    if let Err(error) = self.refresh_automation_binding(&current).await {
                        talos_logging::report_error(&error);
                    }
                }
            }
        }
        if let (true, Err(error)) = (creating_session, &result) {
            self.rollback_first_turn(&session_id, error).await;
        }
        result
    }

    pub(super) async fn rollback_first_turn(&self, session_id: &str, error: &TalosError) {
        // A competing admission may have already persisted placement notices
        // even if it failed before a Turn was recorded and the Session is idle.
        if error.is_code(talos_error::ErrorCode::ActiveTurnRunning)
            || agent_protocol::AgentAdmissionUnconfirmed::contains(error)
            || PlacementAccepted::contains(error)
        {
            return;
        }
        if let Err(error) = self
            .turns
            .run_when_session_idle(session_id, || {
                self.sessions.discard_unstarted_session(session_id)
            })
            .await
        {
            tracing::error!(
                session_id = %session_id,
                error = %error,
                "failed to discard newly created session after failed turn"
            );
        }
    }

    fn validate_turn_binding(
        session: &SessionRecord,
        request: &StartTurnRequest,
    ) -> ServiceResult<()> {
        if request
            .provider_kind
            .is_some_and(|provider_kind| provider_kind != session.provider_kind)
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Session providerKind binding is immutable.",
            ));
        }
        if session.bound_agent_id.is_some()
            && (request.project_id.is_some() || request.current_directory.is_some())
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Dedicated Agent conversations do not bind a project or directory.",
            ));
        }
        if request
            .node_id
            .as_ref()
            .is_some_and(|id| id != talos_types::LOCAL_COMPUTER_ID)
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Session execution host binding is immutable",
            ));
        }
        if request
            .project_id
            .as_deref()
            .is_some_and(|project_id| session.project_id.as_deref() != Some(project_id))
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("session '{}' project binding is immutable", session.id),
            ));
        }
        Ok(())
    }
}

impl TurnService {
    fn start_turn_patch(
        session: &SessionRecord,
        request: &StartTurnPatch,
    ) -> ServiceResult<SessionPatch> {
        if request.user_permission_mode.is_some()
            && request.user_permission_mode != session.conf.user_permission_mode
            && matches!(&session.conf.model_selection, Some(m) if m.agent_options.is_some())
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Change Agent permissions through session/patch before starting a Turn",
            ));
        }
        let mut patch = SessionPatch::default();
        if let Some(selection) = request
            .model_selection
            .as_ref()
            .filter(|selection| Some(*selection) != session.conf.model_selection.as_ref())
        {
            patch.conf = Some(SessionConfigOverridePolicy::single_model_selection_conf(
                selection,
            ));
        }
        if let Some(current_directory) = request.current_directory.clone() {
            match session.current_directory.as_ref() {
                Some(bound) if bound != &current_directory => {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        format!(
                            "session {} is bound to current_directory {}, but request used {}",
                            session.id,
                            bound.display(),
                            current_directory.display()
                        ),
                    ));
                }
                None => {
                    patch.current_directory = Some(OptionalCurrentDirectoryPatch::Set {
                        path: current_directory,
                    });
                }
                Some(_) => {}
            }
        }

        Ok(patch)
    }
}

impl TalosService {
    pub(crate) async fn prepare_automation_turn_hook(
        &self,
        session: &SessionRecord,
        mut input: talos_types::AgentUserInput,
    ) -> ServiceResult<(talos_types::AgentUserInput, Option<super::TurnBeforeCommit>)> {
        let activation = talos_types::explicit_automation_mode(&input)?;
        if activation.is_some() {
            let automation = self.automation()?;
            let context = self
                .sessions
                .build_prepared_agent_context(session, AgentTurnRef::new(&session.id, ""), None)
                .await?;
            input = automation.normalize_activation(&context, input).await?;
        }
        let before_commit = self.session_automation.clone().map(|automation| {
            let hook: super::TurnBeforeCommit = Box::new(move |context, peer| {
                let context = context.clone();
                let peer = peer.to_owned();
                Box::pin(async move {
                    let guard = if let Some(mode) = activation {
                        let guard = automation.lock(&context.session.session_id).await;
                        automation
                            .validate_mode(&context.session.session_id, mode, None, None)
                            .await?;
                        Some(guard)
                    } else {
                        None
                    };
                    if matches!(
                        context.tree_identity,
                        talos_types::SessionTreeIdentity::Primary
                    ) {
                        automation.refresh_context(&context, &peer, false).await?;
                    }
                    Ok(Box::new(guard) as Box<dyn Send>)
                })
            });
            hook
        });
        Ok((input, before_commit))
    }

    pub(crate) async fn refresh_session_settings_binding(
        &self,
        record: &SessionRecord,
    ) -> ServiceResult<super::SettingsRefreshOutcome> {
        if self.turns.core.environment.is_none() {
            return Ok(super::SettingsRefreshOutcome::Unsupported);
        }
        self.nodes
            .validate_environment_node(talos_types::LOCAL_COMPUTER_ID)
            .await?;
        if self.refresh_automation_binding(record).await? {
            return Ok(super::SettingsRefreshOutcome::Refreshed);
        }
        self.turns.refresh_settings_binding(record).await
    }

    async fn refresh_automation_binding(&self, session: &SessionRecord) -> ServiceResult<bool> {
        if let Some(automation) = &self.session_automation {
            if self.turns.core.supports_binding_refresh() {
                automation.refresh_session_binding(session).await?;
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl TurnService {
    pub(crate) fn validate_start_turn_request(request: &StartTurnRequest) -> TalosResult<()> {
        validate_user_input(&request.input)
    }

    pub(crate) fn prepare_start_turn(
        &self,
        request: &StartTurnRequest,
        provider_kind: talos_types::AgentProviderKind,
        bound_agent_id: Option<&str>,
        key: Option<&str>,
    ) -> TalosResult<PreparedTurnSubmission> {
        if key.is_some_and(|k| k.trim().is_empty()) {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Idempotency-Key must not be empty",
            ));
        }
        Ok(Self::prepare_submission(
            key.map(|key| {
                start_turn_hash(request, provider_kind, bound_agent_id).map(|hash| (key, hash))
            })
            .transpose()?,
        ))
    }

    pub(super) fn prepare_submission(key: Option<(&str, String)>) -> PreparedTurnSubmission {
        let request_id = format!("req_{}", Uuid::new_v4().simple());
        PreparedTurnSubmission {
            command: key.map(|(key, request_hash)| agent_protocol::AgentCommandIdentity {
                command: talos_types::IdempotentCommand::TurnSubmission,
                idempotency_key: key.to_owned(),
                request_hash,
                request_id: request_id.clone(),
            }),
            request_id,
            turn_id: format!("turn_{}", Uuid::new_v4().simple()),
            message_id: format!("msg_{}", Uuid::new_v4().simple()),
        }
    }

    pub(super) async fn command_replay(
        &self,
        session: &SessionRecord,
        command: &agent_protocol::AgentCommandIdentity,
    ) -> TalosResult<Option<agent_protocol::CommandReplay>> {
        let sessions = &self.sessions;
        sessions.ensure_execution_supported(&session.id).await?;
        let environment = sessions
            .local_environment(talos_types::LOCAL_COMPUTER_ID, &session.user_id)
            .await?;
        let namespace = sessions.workspace_user_id(session).await?;
        let reply = environment
            .command_replay(
                crate::sessions::SessionService::environment_context(
                    &namespace,
                    Some(session.workspace_id.clone()),
                ),
                agent_protocol::CommandReplayRequest {
                    session_id: session.id.clone(),
                    provider_kind: session.provider_kind,
                    bound_agent_id: session.bound_agent_id.clone(),
                    key: command.idempotency_key.clone(),
                    request_hash: command.request_hash.clone(),
                    turn_input: command.command == talos_types::IdempotentCommand::TurnInput,
                },
            )
            .await?;
        Ok((!reply.request_id.is_empty()).then_some(reply))
    }

    pub(crate) async fn replay_start_turn(
        &self,
        session: &SessionRecord,
        prepared: &PreparedTurnSubmission,
    ) -> TalosResult<Option<StartTurnResponse>> {
        let Some(command) = &prepared.command else {
            return Ok(None);
        };
        self.replay_submission(session, command).await
    }

    async fn replay_submission(
        &self,
        session: &SessionRecord,
        command: &agent_protocol::AgentCommandIdentity,
    ) -> TalosResult<Option<StartTurnResponse>> {
        let Some(reply) = self.command_replay(session, command).await? else {
            return Ok(None);
        };
        if let Err(error) = self.reconcile_execution_events(&session.id).await {
            // The execution runtime already committed this command. A failed presentation
            // acknowledgement cannot turn its accepted replay into a rejection.
            talos_logging::report_error(&error);
            let service = self.clone();
            let id = session.id.clone();
            self.delivery.spawn(async move {
                service.retry_execution_delivery(&id, true).await;
            });
        }
        Ok(Some(StartTurnResponse {
            request_id: reply.request_id,
            message_id: Some(reply.message_id),
            session_id: session.id.clone(),
            turn_id: reply.turn_id,
            status: TurnCommandStatus::Accepted,
        }))
    }

    #[cfg(test)]
    pub(crate) async fn submit_start_turn(
        &self,
        session: SessionRecord,
        request: StartTurnRequest,
        prepared: PreparedTurnSubmission,
    ) -> TalosResult<StartTurnResponse> {
        self.submit_start_turn_inner(session, request, prepared, None, None)
            .await
    }

    pub(crate) async fn submit_start_turn_inner(
        &self,
        session: SessionRecord,
        request: StartTurnRequest,
        prepared: PreparedTurnSubmission,
        start_patch: Option<StartTurnPatch>,
        before_commit: Option<super::TurnBeforeCommit>,
    ) -> TalosResult<StartTurnResponse> {
        Self::validate_start_turn_request(&request)?;
        self.submit_turn_with_hook(
            session,
            TurnSubmission {
                input: request.input,
                intent: AgentRunIntent::Start,
                git_placement: request.git_placement,
                start_patch,
            },
            prepared,
            before_commit,
        )
        .await
    }

    pub(super) async fn submit_turn_with_hook(
        &self,
        session: SessionRecord,
        submission: TurnSubmission,
        prepared: PreparedTurnSubmission,
        before_commit: Option<super::TurnBeforeCommit>,
    ) -> TalosResult<StartTurnResponse> {
        let service = self.clone();
        await_admission(self.delivery.track_admission()?, async move {
            service
                .submit_turn_owned(session, submission, prepared, before_commit)
                .await
        })
        .await
    }

    async fn submit_turn_owned(
        &self,
        session: SessionRecord,
        submission: TurnSubmission,
        prepared: PreparedTurnSubmission,
        before_commit: Option<super::TurnBeforeCommit>,
    ) -> TalosResult<StartTurnResponse> {
        let ownership = self.pin_session(&session.id)?;
        let session_id = session.id.clone();
        self.recover_aborted_admission(&session).await?;
        self.reconcile_session_on_acquisition(&session_id).await?;
        let PreparedTurnSubmission {
            request_id,
            turn_id,
            message_id,
            command,
        } = prepared;
        // Placement runs before admission. Reuse the placement operation and its
        // timeline notices if the client retries before a Turn exists.
        let turn_id = match (&submission.git_placement, &command) {
            (Some(_), Some(key)) => {
                use sha2::{Digest, Sha256};
                let generation = self
                    .sessions
                    .product_history_generation(&session_id)
                    .await?;
                let mut hash = Sha256::new();
                hash.update(session_id.as_bytes());
                hash.update(generation.to_le_bytes());
                hash.update(key.idempotency_key.as_bytes());
                let digest = format!("{:x}", hash.finalize());
                format!("turn_{digest:.32}")
            }
            _ => turn_id,
        };
        let identity = AgentTurnRef::new(&session_id, &turn_id);
        let submitted_at = chrono::Utc::now().timestamp();
        let replay = command.clone();
        let mut placement_completed = false;
        let mut patched_session: Option<SessionRecord> = None;
        let prepare = async {
            let _admission_guard = self
                .execution_gate
                .for_key(talos_types::LOCAL_COMPUTER_ID)
                .read_owned()
                .await;
            let sessions = &self.sessions;
            let session = sessions.load_record(&session_id).await?.ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "The Session no longer exists.",
                )
            })?;
            let prepared_patch = if let Some(start_patch) = submission.start_patch {
                let patch = Self::start_turn_patch(&session, &start_patch)?;
                self.settle_pending_if_idle(&session_id).await?;
                if patch == SessionPatch::default() {
                    None
                } else {
                    sessions.ensure_execution_supported(&session_id).await?;
                    Some(
                        sessions
                            .prepare_session_patch(session.clone(), patch)
                            .await?,
                    )
                }
            } else {
                None
            };
            let proposed = prepared_patch
                .as_ref()
                .map_or(&session, |patch| &patch.record);
            let git_placement = submission.git_placement;
            let input = super::completed_agent_user_input(
                &turn_id,
                &message_id,
                submission.input,
                submitted_at,
            )?;
            let context = if let Some(placement) = git_placement {
                let context = self
                    .prepare_placement(proposed, identity.clone(), placement, &input)
                    .await?;
                placement_completed = true;
                context
            } else {
                sessions
                    .build_agent_context(proposed, identity.clone())
                    .await?
            };
            // Placement authorizes the proposed effective checkout before any
            // settings write. Its operation receipt remains replayable on conflict.
            if let Some(patch) = prepared_patch {
                let patched = sessions.commit_session_patch(patch).await?.ok_or_else(|| {
                    TalosError::new(
                        talos_error::ErrorCode::ResourceNotFound,
                        format!("Session {session_id} was not found."),
                    )
                })?;
                if patched.settings_changed {
                    patched_session = Some(patched.record);
                }
            }
            Ok(AgentRunParams {
                session_input: None,
                subagent_limit: None,
                command,
                automation_origin: None,
                context,
                input,
                intent: submission.intent,
            })
        };
        let execution_result =
            Box::pin(self.start_with_hook(identity.clone(), prepare, before_commit))
                .await
                .map_err(|error| {
                    if placement_completed {
                        PlacementAccepted::mark(error)
                    } else {
                        error
                    }
                });
        if let (Err(error), Some(command)) = (&execution_result, replay) {
            if admission_conflict(error) {
                self.core.session_gate.wait_for_admission(&session_id).await;
                if let Some(reply) = self.replay_submission(&session, &command).await? {
                    return Ok(reply);
                }
            }
        }
        if let (Err(_), Some(record)) = (&execution_result, patched_session.as_ref()) {
            // Admission failed after settings committed. Refresh once Turn ingress drops.
            if let Err(error) = self.refresh_settings_binding(record).await {
                talos_logging::report_error(&error);
            }
        }
        let completion = execution_result?;
        self.spawn_turn_completion(identity, completion, ownership);

        Ok(StartTurnResponse {
            request_id,
            message_id: Some(message_id.clone()),
            session_id,
            turn_id,
            status: TurnCommandStatus::Accepted,
        })
    }
}

/// Keep Service admission and its completion handoff alive if the request is dropped.
/// This task owns only product submission; Harness continues to own execution cleanup.
pub(crate) async fn await_admission<T: Send + 'static>(
    admission_guard: tokio_util::task::task_tracker::TaskTrackerToken,
    admission: impl std::future::Future<Output = TalosResult<T>> + Send + 'static,
) -> TalosResult<T> {
    tokio::spawn(async move {
        let _admission = admission_guard;
        let result = admission.await;
        if let Err(error) = &result {
            error!(error = %error, "Agent admission failed");
        }
        result
    })
    .await
    .map_err(|error| {
        TalosError::internal_with_source(
            "Agent admission task stopped; technical details were withheld.",
            error,
        )
    })?
}
