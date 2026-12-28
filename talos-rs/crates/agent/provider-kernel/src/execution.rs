use agent_protocol::TurnFileScope;
use talos_agent::{
    AgentContext, AgentResult, SessionTurnInputDelivery, SessionTurnParams, SessionTurnResult,
};
use talos_agent_api::{AgentPendingInput, AgentStopReason};
use talos_agent_kernel::{
    build_active_turn_input, ActiveTurnInputDelivery, AgentKernelContinuation,
    AgentKernelExecution, AgentKernelIo, AgentKernelPendingInput, AgentKernelRequest,
    AgentKernelResult, GeneralTurnSkillOptions,
};
use talos_error::TalosError;
use talos_memory::MemoryScope;
use talos_types::{PendingUserAction, UserActionState};
use tokio::sync::{mpsc, oneshot};

use crate::continuation::{build_kernel_continuation, KernelProviderContinuation};
use crate::event_mapper::KernelAgentEventMapper;
use crate::input::{project_input, KernelInputProjection};
use crate::provider::is_primary_session;
use crate::KernelAgentProvider;

pub(crate) async fn execute(
    provider: &KernelAgentProvider,
    mut turn: SessionTurnParams,
) -> AgentResult<SessionTurnResult> {
    let primary = is_primary_session(&turn.context.session);
    let kernel_config = provider.effective_kernel_config(&turn.context);
    if !primary {
        let tool_context = provider.tool_executor.build_context(
            turn.context.session.session_id.clone(),
            turn.context.session.workspace.user_id.clone(),
            Some(kernel_config.clone().into()),
        );
        if let Some(control) = tool_context.worktree_control() {
            let owner = match &turn.context.tree_identity {
                talos_types::SessionTreeIdentity::Primary => &turn.context.session.session_id,
                talos_types::SessionTreeIdentity::Subagent {
                    tree_root_session_id,
                    ..
                } => tree_root_session_id,
            };
            if let Some(checkout) = control
                .current_checkout(&turn.context.session.workspace.user_id, owner)
                .await?
            {
                turn.context.working_directory = checkout.verified.then_some(checkout.path);
            }
        }
    }
    let capture = crate::trajectory::Capture::new(
        turn.context.identity(),
        turn.continuation.is_some(),
        provider.session_history_reader.source_node_id(),
    );
    let projection = project_input(&turn.initial_input)?;
    let continuation_reference = turn
        .continuation
        .as_ref()
        .map(KernelProviderContinuation::decode)
        .transpose()?;
    let continuation = prepare_continuation(
        provider,
        &turn.context,
        &projection,
        &kernel_config.workspace_dir,
        continuation_reference.as_ref(),
    )
    .await?;
    let mut mapper = match continuation_reference.as_ref() {
        Some(reference) => KernelAgentEventMapper::resumed(
            turn.events.clone(),
            &reference.message_id,
            &reference.block_id,
            &reference.call_id,
        )?,
        None => KernelAgentEventMapper::new(turn.events.clone()),
    };
    let result = execute_mapped(
        provider,
        provider
            .build_kernel(&turn.context.session)
            .with_trajectory_recorder(capture.recorder()),
        &mut turn,
        &mut mapper,
        projection,
        continuation,
        kernel_config,
    )
    .await;
    // The same invocation completes this bounded optional handoff before its
    // canonical waiting/terminal settlement can become visible. Errors remain optional.
    capture
        .flush(provider.session_history_reader.as_ref())
        .await;
    match result {
        Ok(completion) => Ok(completion),
        Err(error) => Err(mapper.settle_failure(error).await),
    }
}

async fn execute_mapped(
    provider: &KernelAgentProvider,
    kernel: talos_agent_kernel::AgentKernel,
    turn: &mut SessionTurnParams,
    mapper: &mut KernelAgentEventMapper,
    projection: KernelInputProjection,
    continuation: Option<AgentKernelContinuation>,
    kernel_config: talos_config::AgentKernelConfig,
) -> AgentResult<SessionTurnResult> {
    let request = build_request(provider, turn, projection, continuation, kernel_config).await?;
    let (kernel_input_tx, kernel_input_rx) = mpsc::channel(32);
    let mut execution = kernel.execute(
        request,
        AgentKernelIo {
            input: kernel_input_rx,
            tasks: turn.control.tasks(),
        },
    )?;
    let mut input_open = true;
    let mut pending_input: Option<(SessionTurnInputDelivery, oneshot::Receiver<()>)> = None;

    loop {
        tokio::select! {
            event = execution.events.recv() => {
                let Some(event) = event else {
                    break;
                };
                mapper.map(event).await?;
            }
            delivery = turn.input.receive(), if input_open && pending_input.is_none() => {
                let Some(delivery) = delivery else {
                    input_open = false;
                    continue;
                };
                match project_live_input(provider, &turn.context, delivery.input()).await {
                    Ok(input) => {
                        let (accepted_tx, accepted_rx) = oneshot::channel();
                        if kernel_input_tx
                            .send(ActiveTurnInputDelivery::new(input, accepted_tx))
                            .await
                            .is_err()
                        {
                            delivery.reject(TalosError::new(talos_error::ErrorCode::InvalidRequest,
                                "Kernel input receiver is closed",
                            ));
                            continue;
                        }
                        pending_input = Some((delivery, accepted_rx));
                    }
                    Err(error) => delivery.reject(error),
                }
            }
            accepted = async {
                (&mut pending_input
                    .as_mut()
                    .expect("pending input exists")
                    .1)
                    .await
            }, if pending_input.is_some() => {
                let (delivery, _) = pending_input.take().expect("pending input exists");
                match accepted {
                    Ok(()) => delivery.accept(),
                    Err(_) => delivery.reject(TalosError::new(talos_error::ErrorCode::InvalidRequest,
                        "Kernel stopped before accepting live input",
                    )),
                }
            }
        }
    }
    if let Some((delivery, accepted_rx)) = pending_input {
        match accepted_rx.await {
            Ok(()) => delivery.accept(),
            Err(_) => delivery.reject(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Kernel stopped before accepting live input",
            )),
        }
    }
    drop(kernel_input_tx);
    let result = await_kernel_result(execution).await?;
    map_result(mapper, result).await
}

fn publication_available(provider: &KernelAgentProvider, context: &AgentContext) -> bool {
    context.session.session_kind == talos_types::SessionKind::Standard
        && matches!(
            context.tree_identity,
            talos_types::SessionTreeIdentity::Primary
        )
        && provider.skill_roots_resolver.publication_available()
}

async fn build_request(
    provider: &KernelAgentProvider,
    invocation: &mut SessionTurnParams,
    projection: KernelInputProjection,
    continuation: Option<AgentKernelContinuation>,
    kernel_config: talos_config::AgentKernelConfig,
) -> AgentResult<AgentKernelRequest> {
    let context = &invocation.context;
    let resolved_attachments =
        resolve_attachments(provider, context, &projection.input.file_ids).await?;
    let user_workspace_memory = talos_prompt::load_user_workspace_memory(
        provider.user_workspace_memory_reader.as_ref(),
        &MemoryScope {
            workspace_id: context.session.workspace.workspace_id.clone(),
            user_id: context.session.workspace.user_id.clone(),
            workspace_root: context.session.workspace.root.clone(),
        },
    )
    .await?;
    let skill_options = if is_primary_session(&context.session) {
        if !projection.skills.is_empty() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Primary Sessions do not support skill execution",
            ));
        }
        GeneralTurnSkillOptions {
            publication_available: false,
            selected: Vec::new(),
            roots: Some(talos_skills::SkillRoots {
                roots: Vec::new(),
                state_path: std::path::Path::new(&kernel_config.workspace_dir)
                    .join("skills-state.json"),
                max_skill_md_bytes: kernel_config.skills.max_skill_md_bytes,
                max_available_summary_bytes: kernel_config.skills.max_available_summary_bytes,
            }),
        }
    } else {
        let skill_roots = provider.skill_roots_resolver.skill_roots(&kernel_config)?;
        GeneralTurnSkillOptions {
            publication_available: publication_available(provider, context),
            selected: projection.skills,
            roots: Some(skill_roots),
        }
    };

    Ok(AgentKernelRequest {
        session_id: context.session.session_id.clone(),
        user_id: context.session.workspace.user_id.clone(),
        turn_id: context.turn_id.clone(),
        provider_kind: context.session.provider_kind,
        bound_agent_id: context.session.bound_agent_id.clone(),
        workspace_id: context.session.workspace.workspace_id.clone(),
        working_directory: context.working_directory.clone(),
        input: projection.input,
        continuity_goal: invocation.continuity_goal.take(),
        resolved_attachments,
        model_selection: context.model_selection.clone(),
        model: context.configured_model()?.clone(),
        environment: context.environment.clone(),
        kernel_config,
        continuation,
        skill_options,
        user_workspace_memory,
    })
}

async fn prepare_continuation(
    provider: &KernelAgentProvider,
    context: &AgentContext,
    projection: &KernelInputProjection,
    workspace_root: &str,
    reference: Option<&KernelProviderContinuation>,
) -> AgentResult<Option<AgentKernelContinuation>> {
    let Some(reference) = reference else {
        if projection.user_action.is_some() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "UserAction response requires a Kernel continuation",
            ));
        }
        return Ok(None);
    };
    let (action_id, response) = projection.user_action.clone().ok_or_else(|| {
        TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Kernel continuation requires one UserAction response",
        )
    })?;
    build_kernel_continuation(
        provider,
        context,
        std::path::Path::new(workspace_root),
        reference,
        &action_id,
        response,
    )
    .await
    .map(Some)
}

async fn project_live_input(
    provider: &KernelAgentProvider,
    context: &AgentContext,
    message: &talos_agent_api::AgentMessage,
) -> AgentResult<talos_agent_kernel::ActiveTurnInput> {
    let projection = project_input(message)?;
    if projection.user_action.is_some() || !projection.skills.is_empty() {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "live Kernel input supports only text and files",
        ));
    }
    prepare_live_input(provider, context, projection.input).await
}

pub(crate) async fn prepare_live_input(
    provider: &KernelAgentProvider,
    context: &AgentContext,
    input: talos_agent_kernel::UserInput,
) -> AgentResult<talos_agent_kernel::ActiveTurnInput> {
    let resolved = resolve_attachments(provider, context, &input.file_ids).await?;
    let llm_provider = provider
        .llm_provider_router
        .provider_for(&context.model_selection.model_ref)?;
    let mut active = build_active_turn_input(
        input,
        resolved,
        context.configured_model()?,
        llm_provider.as_ref(),
    )?;
    // Live input accepts text and files. Keep the original text for history and
    // deferred delivery, and add selected documents only to the model projection.
    if !is_primary_session(&context.session)
        && talos_skills::catalog::mentions_portable_skill(&active.input.text)
    {
        let config = provider.effective_kernel_config(context);
        let roots = provider.skill_roots_resolver.skill_roots(&config)?;
        let mut skills = talos_skills::LocalSkillProvider::new(roots);
        if publication_available(provider, context) {
            skills = skills.with_publication_target(&context.session.session_id);
        }
        let injections = skills.portable_injections(active.input.text.clone(), Vec::new())?;
        if let Some(body) = talos_prompt::build_skill_injection_payload(&injections) {
            active.message.content.push_str("\n\n");
            active.message.content.push_str(&body);
        }
    }
    Ok(active)
}

async fn resolve_attachments(
    provider: &KernelAgentProvider,
    context: &AgentContext,
    file_ids: &[String],
) -> AgentResult<Vec<talos_agent_kernel::ResolvedAttachment>> {
    if file_ids.is_empty() {
        return Ok(Vec::new());
    }
    let resolved = provider
        .attachment_reader
        .read(
            &TurnFileScope {
                owner_user_id: context.session.workspace.user_id.clone(),
                project_id: context.project_id.clone(),
            },
            file_ids,
        )
        .await?;
    Ok(resolved
        .into_iter()
        .map(|attachment| talos_agent_kernel::ResolvedAttachment {
            file_id: attachment.file_id,
            filename: attachment.filename,
            media_type: attachment.media_type,
            size_bytes: attachment.size_bytes,
            bytes: attachment.bytes,
        })
        .collect())
}

async fn await_kernel_result(execution: AgentKernelExecution) -> AgentResult<AgentKernelResult> {
    execution.result.await.map_err(|error| {
        TalosError::from_source(
            talos_error::ErrorCode::InternalError,
            "Kernel task stopped",
            error,
        )
    })?
}

async fn map_result(
    mapper: &mut KernelAgentEventMapper,
    result: AgentKernelResult,
) -> AgentResult<SessionTurnResult> {
    match result {
        AgentKernelResult::Completed { stop_reason, .. } => {
            mapper.finish_completed().await?;
            Ok(SessionTurnResult::Completed {
                stop_reason: map_stop_reason(stop_reason)?,
            })
        }
        AgentKernelResult::WaitingForInput {
            pending, metrics, ..
        } => match *pending {
            AgentKernelPendingInput::UserAction {
                action_id,
                call_id,
                tool_name,
                params,
            } => {
                let (message_id, block_id) = mapper.waiting_handles(&call_id)?;
                let message_id = message_id.to_string();
                let block_id = block_id.to_string();
                let continuation = KernelProviderContinuation::new(
                    action_id.clone(),
                    call_id.clone(),
                    tool_name,
                    message_id,
                    block_id.clone(),
                    metrics,
                )
                .encode()?;
                Ok(SessionTurnResult::WaitingForInput {
                    pending: Box::new(AgentPendingInput::UserAction {
                        action: PendingUserAction {
                            action_id,
                            call_id,
                            item_id: Some(block_id),
                            state: UserActionState::Pending,
                            params,
                        },
                    }),
                    continuation,
                })
            }
        },
    }
}

fn map_stop_reason(reason: talos_agent_kernel::StopReason) -> AgentResult<AgentStopReason> {
    match reason {
        talos_agent_kernel::StopReason::EndTurn => Ok(AgentStopReason::EndTurn),
        talos_agent_kernel::StopReason::ModelOutputLimit => Ok(AgentStopReason::OutputLimit),
        talos_agent_kernel::StopReason::TransferUnresolved => {
            Ok(AgentStopReason::TransferUnresolved)
        }
        talos_agent_kernel::StopReason::WaitingUserAction => Err(TalosError::new(
            talos_error::ErrorCode::InternalError,
            "Kernel completed result cannot use waiting stop reason",
        )),
    }
}
