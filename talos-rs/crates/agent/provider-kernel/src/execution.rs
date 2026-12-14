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
use crate::KernelAgentProvider;

pub(crate) async fn execute(
    provider: &KernelAgentProvider,
    mut turn: SessionTurnParams,
) -> AgentResult<SessionTurnResult> {
    let kernel_config = provider.effective_kernel_config(&turn.context);
    let tool_context = provider.tool_executor.build_context(
        turn.context.session.session_id.clone(),
        turn.context.session.workspace.user_id.clone(),
        Some(kernel_config.clone().into()),
    );
    if let Some(control) = tool_context.worktree_control() {
        if let Some(checkout) = resolve_turn_checkout(control.as_ref(), &turn.context).await? {
            turn.context.working_directory = Some(checkout);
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

async fn build_request(
    provider: &KernelAgentProvider,
    invocation: &SessionTurnParams,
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
    let skill_roots = provider.skill_roots_resolver.skill_roots(&kernel_config)?;

    Ok(AgentKernelRequest {
        session_id: context.session.session_id.clone(),
        user_id: context.session.workspace.user_id.clone(),
        turn_id: context.turn_id.clone(),
        agent_id: context.session.agent_id.clone(),
        workspace_id: context.session.workspace.workspace_id.clone(),
        working_directory: context.working_directory.clone(),
        input: projection.input,
        resolved_attachments,
        model_selection: context.model_selection.clone(),
        model: context.configured_model()?.clone(),
        environment: context.environment.clone(),
        kernel_config,
        continuation,
        skill_options: GeneralTurnSkillOptions {
            selected: projection.skills,
            roots: Some(skill_roots),
        },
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
    build_active_turn_input(
        input,
        resolved,
        context.configured_model()?,
        llm_provider.as_ref(),
    )
}

async fn resolve_attachments(
    provider: &KernelAgentProvider,
    context: &AgentContext,
    file_ids: &[String],
) -> AgentResult<Vec<talos_agent_kernel::ResolvedAttachment>> {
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

async fn resolve_turn_checkout(
    control: &dyn talos_tools::WorktreeControl,
    context: &AgentContext,
) -> AgentResult<Option<std::path::PathBuf>> {
    let user_id = &context.session.workspace.user_id;
    match &context.tree_identity {
        talos_types::SessionTreeIdentity::Primary => {
            control
                .current_checkout(user_id, &context.session.session_id)
                .await
        }
        talos_types::SessionTreeIdentity::Subagent {
            tree_root_session_id,
            ..
        } => match control
            .current_checkout(user_id, &context.session.session_id)
            .await?
        {
            Some(checkout) => Ok(Some(checkout)),
            None => {
                control
                    .current_checkout(user_id, tree_root_session_id)
                    .await
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use talos_agent::AgentSessionContext;
    use talos_config::EffectiveWorkspace;
    use talos_tools::{CheckoutFuture, WorktreeControl, WorktreeUpdateStream};
    use talos_types::{
        AgentPath, AgentTurnRef, ModelRef, ModelSelection, SessionTreeIdentity, UserPermissionMode,
    };

    struct MockWorktreeControl {
        bindings: HashMap<String, PathBuf>,
    }

    impl WorktreeControl for MockWorktreeControl {
        fn execute(
            &self,
            _user_id: String,
            _request: talos_types::WorktreeRequest,
        ) -> WorktreeUpdateStream {
            unimplemented!("execute is not used in resolve_turn_checkout tests")
        }

        fn current_checkout<'a>(
            &'a self,
            _user_id: &'a str,
            session_id: &'a str,
        ) -> CheckoutFuture<'a> {
            let found = self.bindings.get(session_id).cloned();
            Box::pin(async move { Ok(found) })
        }
    }

    fn test_context(session_id: &str, tree_identity: SessionTreeIdentity) -> AgentContext {
        AgentContext {
            tree_identity,
            history_cursor: Default::default(),
            session: AgentSessionContext {
                definition: None,
                session_id: session_id.into(),
                agent_id: "default".into(),
                workspace: EffectiveWorkspace {
                    workspace_id: "default".into(),
                    user_id: "alice".into(),
                    root: PathBuf::from("/workspace"),
                },
            },
            turn_id: "turn-1".into(),
            project_id: None,
            working_directory: Some(PathBuf::from("/fallback")),
            environment: None,
            model: None,
            model_selection: ModelSelection::without_reasoning(ModelRef {
                provider: "anthropic".into(),
                id: "claude".into(),
            }),
            permission_mode: Some(UserPermissionMode::default()),
        }
    }

    #[tokio::test]
    async fn child_first_worktree_resolution_prefers_subagent_binding_and_falls_back_to_root() {
        let control = MockWorktreeControl {
            bindings: HashMap::from([
                ("root-1".to_string(), PathBuf::from("/worktrees/root")),
                (
                    "child-isolated".to_string(),
                    PathBuf::from("/worktrees/child"),
                ),
            ]),
        };

        let isolated = test_context(
            "child-isolated",
            SessionTreeIdentity::Subagent {
                parent: AgentTurnRef::new("root-1", "t0"),
                tree_root_session_id: "root-1".into(),
                path: AgentPath::root().join("worker").unwrap(),
            },
        );
        assert_eq!(
            resolve_turn_checkout(&control, &isolated).await.unwrap(),
            Some(PathBuf::from("/worktrees/child"))
        );

        let inherited = test_context(
            "child-inherit",
            SessionTreeIdentity::Subagent {
                parent: AgentTurnRef::new("root-1", "t0"),
                tree_root_session_id: "root-1".into(),
                path: AgentPath::root().join("verifier").unwrap(),
            },
        );
        assert_eq!(
            resolve_turn_checkout(&control, &inherited).await.unwrap(),
            Some(PathBuf::from("/worktrees/root"))
        );

        let unbound_child = test_context(
            "orphan-child",
            SessionTreeIdentity::Subagent {
                parent: AgentTurnRef::new("root-2", "t0"),
                tree_root_session_id: "root-2".into(),
                path: AgentPath::root().join("reader").unwrap(),
            },
        );
        assert_eq!(
            resolve_turn_checkout(&control, &unbound_child)
                .await
                .unwrap(),
            None
        );
    }
}
