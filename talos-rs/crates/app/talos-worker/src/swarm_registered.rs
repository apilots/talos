//! Production ports for a registered Worker without a cohosted product.
//! Scheduler, routing decisions, tools, board and worktree execution are local.
use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
};

use agent_client::AgentSessionDataClient;
use agent_pb::{
    self as pb, apply_worker_session_effect_request::Effect,
    apply_worker_session_effect_response::Result as Reply,
};
use agent_protocol::{
    generated_pb_codecs as gen, harness_pb, WorkerEnvironment, WorkerEnvironmentContext,
};
use async_trait::async_trait;
use futures_util::StreamExt;
use talos_agent_api::{ActiveTurnState, AgentEvent, AgentInterruptOutcome, TimelineSystemNotice};
use talos_agent_store::WorkerExecutionStore;
use talos_agent_swarm::{
    ports::{SwarmRuntimePorts, SwarmSession, SwarmSessionPort, SwarmTimelinePort},
    SwarmActiveTurn, SwarmService, SwarmTurnPort,
};
use talos_auth::Actor;
use talos_config::Config;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    AgentPath, AgentProviderKind, AgentTurnRef, ModelSelection, SessionConf, SessionUsage,
    WorktreeCommand, WorktreeRequest, WorktreeResult, WorktreeUpdate,
};

use crate::{TalosWorker, WorkerRpcHost};

pub(crate) async fn initialize(
    worker: &TalosWorker,
    host: &WorkerRpcHost,
    client: AgentSessionDataClient,
) -> TalosResult<Arc<SwarmService>> {
    let config = worker.config();
    let max_active_subagent_turns = config
        .read()
        .expect("Worker config lock")
        .agent
        .subagent_admission
        .max_active_turns;
    let ports = Arc::new(RegisteredSwarmPorts {
        env: Arc::new(worker.build_manager(Some(host.session_owner()))),
        store: worker.execution_store.clone(),
        config,
        client,
    });
    worker
        .initialize_swarm(SwarmRuntimePorts {
            sessions: ports.clone(),
            turns: ports.clone(),
            timeline: ports,
            max_active_subagent_turns,
        })
        .await
}

struct RegisteredSwarmPorts {
    client: AgentSessionDataClient,
    env: Arc<dyn WorkerEnvironment>,
    store: Arc<WorkerExecutionStore>,
    config: Arc<RwLock<Config>>,
}

fn context(session: &SwarmSession) -> WorkerEnvironmentContext {
    WorkerEnvironmentContext {
        user_id: session.user_id.clone(),
        username: None,
        workspace_id: Some(session.workspace_id.clone()),
    }
}

fn protocol_error() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Unexpected Worker Session effect response.",
    )
}

fn decode(binding: pb::WorkerSessionBinding) -> TalosResult<SwarmSession> {
    let mut usage = SessionUsage::default();
    usage.tokens.total_tokens = binding.total_tokens;
    Ok(SwarmSession {
        id: binding.session_id,
        user_id: binding.user_id,
        agent_id: binding.agent_id,
        execution_node_id: binding.execution_node_id,
        workspace_id: binding.workspace_id,
        conf: SessionConf {
            model_selection: binding
                .model_selection
                .map(|model| harness_pb::decode_model_selection(Some(model)))
                .transpose()?,
            user_permission_mode: binding
                .permission_mode
                .map(|mode| gen::decode_permission_mode(mode, protocol_error))
                .transpose()?,
        },
        current_directory: binding.current_directory.map(PathBuf::from),
        usage,
        latest_turn_seq: binding.latest_turn_seq,
    })
}

impl RegisteredSwarmPorts {
    async fn done(&self, id: &str, effect: Effect) -> TalosResult<()> {
        match self.client.apply_session_effect(id, effect).await? {
            Reply::Done(_) => Ok(()),
            _ => Err(protocol_error()),
        }
    }

    async fn active(&self, id: &str, effect: Effect) -> TalosResult<Option<SwarmActiveTurn>> {
        use pb::worker_active_turn::State;
        match self.client.apply_session_effect(id, effect).await? {
            Reply::Done(_) => Ok(None),
            Reply::ActiveTurn(value) => Ok(Some(SwarmActiveTurn {
                turn_id: value.turn_id,
                state: match State::try_from(value.state).map_err(|_| protocol_error())? {
                    State::Running => ActiveTurnState::Running,
                    State::WaitingForInput => ActiveTurnState::WaitingForInput,
                    State::Cancelling => ActiveTurnState::Cancelling,
                },
                cancellation_requested: value.cancellation_requested,
                action_id: value.action_id,
            })),
            _ => Err(protocol_error()),
        }
    }
}

#[async_trait]
impl SwarmSessionPort for RegisteredSwarmPorts {
    async fn load_session(&self, actor: &Actor, id: &str) -> TalosResult<SwarmSession> {
        let value = self.client.read_session_binding(id).await?;
        if value.user_id != actor.user_id || value.tree_root_session_id.is_some() {
            return Err(TalosError::authorization_denied());
        }
        decode(value)
    }

    async fn load_subagent_history(
        &self,
        actor: &Actor,
        id: &str,
        root: &str,
    ) -> TalosResult<SwarmSession> {
        let value = self.client.read_session_binding(id).await?;
        if value.user_id != actor.user_id || value.tree_root_session_id.as_deref() != Some(root) {
            return Err(TalosError::authorization_denied());
        }
        decode(value)
    }

    async fn load_record(&self, id: &str) -> TalosResult<Option<SwarmSession>> {
        match self.client.read_session_binding(id).await {
            Ok(value) => decode(value).map(Some),
            Err(err) if err.is_code(ErrorCode::SessionNotFound) => Ok(None),
            Err(err) => Err(err),
        }
    }

    async fn ensure_execution_supported(&self, id: &str) -> TalosResult<()> {
        self.client.read_session_binding(id).await.map(|_| ())
    }

    async fn effective_model(&self, session: &SwarmSession) -> TalosResult<ModelSelection> {
        session.conf.model_selection.clone().ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Session has no persisted model selection.",
            )
        })
    }

    async fn kernel_provider_available(&self, session: &SwarmSession) -> TalosResult<bool> {
        self.env
            .read_agent_definition(
                context(session),
                agent_protocol::AgentDefinitionReadParams {
                    agent_id: session.agent_id.clone(),
                },
            )
            .await
            .map(|def| def.provider_kind == AgentProviderKind::Kernel && def.provider_available)
    }

    async fn count_child_sessions(&self, root_id: &str, limit: usize) -> TalosResult<usize> {
        match self
            .client
            .apply_session_effect(
                root_id,
                Effect::CountChildren(limit.try_into().map_err(|_| protocol_error())?),
            )
            .await?
        {
            Reply::ChildCount(count) => Ok(count as usize),
            _ => Err(protocol_error()),
        }
    }

    async fn stage_child(
        &self,
        parent: &SwarmSession,
        turn: AgentTurnRef,
        path: AgentPath,
        parent_model: ModelSelection,
        member_model: Option<ModelSelection>,
    ) -> TalosResult<SwarmSession> {
        let value = self
            .client
            .stage_child_binding(turn, &path, parent_model, member_model)
            .await?;
        if value.user_id != parent.user_id
            || value.execution_node_id != parent.execution_node_id
            || value.agent_id != parent.agent_id
            || value.workspace_id != parent.workspace_id
            || value.tree_root_session_id.as_deref() != Some(parent.id.as_str())
        {
            return Err(TalosError::authorization_denied());
        }
        decode(value)
    }

    async fn delete_subagent_session(&self, session: SwarmSession) -> TalosResult<()> {
        self.done(&session.id, Effect::DeleteChild(pb::Empty {}))
            .await
    }

    async fn set_member_model(
        &self,
        session: &SwarmSession,
        model: &ModelSelection,
    ) -> TalosResult<Option<SwarmSession>> {
        match self
            .client
            .apply_session_effect(
                &session.id,
                Effect::SetChildModel(harness_pb::encode_model_selection(model.clone())),
            )
            .await?
        {
            Reply::Binding(binding) => {
                if binding.session_id != session.id
                    || binding.user_id != session.user_id
                    || binding.agent_id != session.agent_id
                    || binding.execution_node_id != session.execution_node_id
                    || binding.workspace_id != session.workspace_id
                    || binding.tree_root_session_id.is_none()
                {
                    return Err(TalosError::authorization_denied());
                }
                decode(binding).map(Some)
            }
            Reply::Done(_) => Ok(None),
            _ => Err(protocol_error()),
        }
    }

    async fn resolve_working_directory(
        &self,
        session: &SwarmSession,
    ) -> TalosResult<Option<PathBuf>> {
        if let Some(binding) = self
            .store
            .worktree_binding(&session.user_id, &session.id)
            .await?
        {
            return Ok(Some(binding.checkout_root));
        }
        match self
            .client
            .apply_session_effect(&session.id, Effect::ResolveDirectory(pb::Empty {}))
            .await?
        {
            Reply::Done(_) => Ok(None),
            Reply::Directory(path) => Ok(Some(path.into())),
            _ => Err(protocol_error()),
        }
    }

    async fn run_worktree_command(
        &self,
        session: &SwarmSession,
        command: WorktreeCommand,
        operation_id: String,
    ) -> TalosResult<WorktreeResult> {
        let mut updates = self
            .env
            .worktree(
                context(session),
                WorktreeRequest {
                    session_id: session.id.clone(),
                    operation_id,
                    directory: session.current_directory.clone(),
                    caller: None,
                    command,
                },
            )
            .await?;
        while let Some(update) = updates.next().await {
            if let WorktreeUpdate::Completed(result) = update? {
                return Ok(result);
            }
        }
        Err(protocol_error())
    }
}

#[async_trait]
impl SwarmTurnPort for RegisteredSwarmPorts {
    fn validate_depth(&self, path: &AgentPath) -> TalosResult<()> {
        let limit = self
            .config
            .read()
            .expect("Worker config lock")
            .agent
            .subagent_admission
            .max_depth
            .get();
        if path.depth() > limit {
            return Err(TalosError::new(
                ErrorCode::SessionBudgetExceeded,
                format!("Delegation is limited to {limit} child levels."),
            ));
        }
        Ok(())
    }

    async fn ensure_agent_available(&self, session: &SwarmSession) -> TalosResult<()> {
        self.env
            .read_agent_definition(
                context(session),
                agent_protocol::AgentDefinitionReadParams {
                    agent_id: session.agent_id.clone(),
                },
            )
            .await
            .map(|_| ())
    }

    async fn read_active_turn(&self, id: &str) -> TalosResult<Option<SwarmActiveTurn>> {
        Ok(self
            .store
            .local_active_turn(id)
            .await?
            .map(|(turn_id, action_id)| {
                let state = if action_id.is_some() {
                    ActiveTurnState::WaitingForInput
                } else {
                    ActiveTurnState::Running
                };
                SwarmActiveTurn {
                    turn_id,
                    state,
                    cancellation_requested: false,
                    action_id,
                }
            }))
    }

    async fn refresh_active_turn(
        &self,
        session: &SwarmSession,
    ) -> TalosResult<Option<SwarmActiveTurn>> {
        self.active(&session.id, Effect::RefreshActiveTurn(pb::Empty {}))
            .await
    }

    async fn settle_pending_if_idle(&self, id: &str) -> TalosResult<()> {
        self.done(id, Effect::SettleIdleTurn(pb::Empty {})).await
    }

    async fn start_turn(&self, session: &SwarmSession, prompt: String) -> TalosResult<String> {
        match self
            .client
            .apply_session_effect(&session.id, Effect::StartTurn(prompt))
            .await?
        {
            Reply::StartedTurnId(id) => Ok(id),
            _ => Err(protocol_error()),
        }
    }

    async fn message_turn(
        &self,
        session: &SwarmSession,
        turn_id: &str,
        message: String,
    ) -> TalosResult<()> {
        self.done(
            &session.id,
            Effect::MessageTurn(pb::WorkerTurnMessage {
                turn_id: turn_id.into(),
                text: message,
            }),
        )
        .await
    }

    async fn interrupt_turn(
        &self,
        session: &SwarmSession,
        turn_id: &str,
    ) -> TalosResult<AgentInterruptOutcome> {
        use pb::worker_turn_interrupted::Outcome;
        let Reply::Interrupted(reply) = self
            .client
            .apply_session_effect(&session.id, Effect::InterruptTurn(turn_id.into()))
            .await?
        else {
            return Err(protocol_error());
        };
        Ok(match reply.outcome.ok_or_else(protocol_error)? {
            Outcome::Cancelled(_) => AgentInterruptOutcome::Cancelled,
            Outcome::Completed(_) => AgentInterruptOutcome::Completed,
            Outcome::CleanupUnconfirmed(task_count) => {
                AgentInterruptOutcome::CleanupUnconfirmed { task_count }
            }
        })
    }
}

#[async_trait]
impl SwarmTimelinePort for RegisteredSwarmPorts {
    async fn get_latest_terminal_event(&self, id: &str) -> TalosResult<Option<AgentEvent>> {
        Ok(self
            .store
            .terminal_events(id, None, 1)
            .await?
            .pop()
            .map(|(_, event)| event))
    }

    async fn publish_notice(&self, notice: TimelineSystemNotice) -> TalosResult<()> {
        self.done(
            &notice.identity.session_id,
            Effect::PublishNotice(pb::WorkerTimelineNotice {
                turn_id: notice.identity.turn_id,
                occurred_at: notice.occurred_at,
                notice: Some(harness_pb::encode_system_notice(notice.notice)),
            }),
        )
        .await
    }
}
