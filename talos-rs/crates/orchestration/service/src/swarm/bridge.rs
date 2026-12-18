//! Embedded compatibility adapter for ordinary Session metadata and projection.
//! Lifecycle decisions, reconciliation and board mutations belong to the Agent runtime.

use std::{path::PathBuf, sync::Arc};

use async_trait::async_trait;
use talos_agent_api::{AgentEvent, AgentTurnRef, TimelineSystemNotice};
use talos_agent_swarm::ports::{SwarmSession, SwarmSessionPort, SwarmTimelinePort};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::SessionRecord;
use talos_types::{
    talos::SessionSource, AgentPath, AgentProviderKind, ModelSelection, SessionConf,
    SessionConfigOverridePolicy, SessionPatch, SessionTreeIdentity, WorktreeCommand,
    WorktreeResult,
};

use crate::{
    access::ResourceAccessService,
    session::{CreateSessionParams, SessionService},
    Actor, TimelineEventService,
};

pub(crate) struct EmbeddedSwarmSessions {
    pub access: ResourceAccessService,
    pub sessions: Arc<SessionService>,
}

fn snapshot(record: SessionRecord) -> SwarmSession {
    SwarmSession {
        id: record.id,
        user_id: record.user_id,
        agent_id: record.agent_id,
        execution_node_id: record.execution_node_id,
        workspace_id: record.workspace_id,
        conf: record.conf,
        current_directory: record.current_directory,
        usage: record.usage,
        latest_turn_seq: record.latest_turn_seq,
    }
}

/// Reload product metadata at the effect boundary, never reconstructing a
/// mutable SessionRecord from a stale Swarm snapshot.
pub(crate) async fn load_bound_record(
    sessions: &SessionService,
    session: &SwarmSession,
) -> TalosResult<SessionRecord> {
    sessions
        .load_record(&session.id)
        .await?
        .filter(|record| {
            record.execution_node_id == session.execution_node_id
                && record.user_id == session.user_id
                && record.agent_id == session.agent_id
                && record.workspace_id == session.workspace_id
        })
        .ok_or_else(TalosError::authorization_denied)
}

#[async_trait]
impl SwarmSessionPort for EmbeddedSwarmSessions {
    async fn load_session(&self, actor: &Actor, id: &str) -> TalosResult<SwarmSession> {
        self.access.load_session(actor, id).await.map(snapshot)
    }

    async fn load_subagent_history(
        &self,
        actor: &Actor,
        id: &str,
        expected_root: &str,
    ) -> TalosResult<SwarmSession> {
        let record = self.access.load_history_session(actor, id).await?;
        if record.user_id != actor.user_id
            || !matches!(&record.tree_identity, SessionTreeIdentity::Subagent { tree_root_session_id, .. } if tree_root_session_id == expected_root)
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(snapshot(record))
    }

    async fn load_record(&self, id: &str) -> TalosResult<Option<SwarmSession>> {
        self.sessions
            .load_record(id)
            .await
            .map(|record| record.map(snapshot))
    }

    async fn ensure_execution_supported(&self, id: &str) -> TalosResult<()> {
        self.sessions.ensure_execution_supported(id).await
    }

    async fn effective_model(&self, session: &SwarmSession) -> TalosResult<ModelSelection> {
        let record = load_bound_record(&self.sessions, session).await?;
        self.sessions
            .session_info(&record)
            .await
            .map(|info| info.model_selection)
    }

    async fn kernel_provider_available(&self, session: &SwarmSession) -> TalosResult<bool> {
        let env = self
            .access
            .coordinator_arc()
            .worker_environment(&session.execution_node_id, &session.user_id)
            .await?;
        let ctx = agent_protocol::WorkerEnvironmentContext {
            user_id: session.user_id.clone(),
            username: None,
            workspace_id: Some(session.workspace_id.clone()),
        };
        match env
            .read_agent_definition(
                ctx.clone(),
                agent_protocol::AgentDefinitionReadParams {
                    agent_id: session.agent_id.clone(),
                },
            )
            .await
        {
            Ok(def) => Ok(def.provider_kind == AgentProviderKind::Kernel && def.provider_available),
            Err(err)
                if err.is_code(ErrorCode::ServiceUnavailable)
                    || err.is_code(ErrorCode::ResourceNotFound) =>
            {
                env.list_models(
                    ctx,
                    agent_protocol::ModelListParams {
                        agent_id: Some(session.agent_id.clone()),
                        provider_kind: None,
                    },
                )
                .await
                .map(|catalog| catalog.default_model_selection.agent_options.is_none())
            }
            Err(err) => Err(err),
        }
    }

    async fn count_child_sessions(&self, root_id: &str, limit: usize) -> TalosResult<usize> {
        self.sessions
            .list_subagent_tree_records(root_id.to_owned(), Some(limit))
            .await
            .map(|records| records.len())
    }

    async fn stage_child(
        &self,
        parent: &SwarmSession,
        turn: AgentTurnRef,
        path: AgentPath,
        parent_model: ModelSelection,
        member_model: Option<ModelSelection>,
    ) -> TalosResult<SwarmSession> {
        let parent = load_bound_record(&self.sessions, parent).await?;
        let mut source = SessionSource::system();
        source.environment = parent.environment;
        self.sessions
            .create_subagent_session(
                CreateSessionParams {
                    session_id: None,
                    source,
                    user_id: parent.user_id,
                    target_agent: parent.agent_id,
                    execution_node_id: parent.execution_node_id,
                    model_selection: Some(parent_model),
                    conf: Some(SessionConf {
                        model_selection: member_model,
                        user_permission_mode: parent.conf.user_permission_mode,
                    }),
                    workspace_id: parent.workspace_id,
                    project_id: parent.project_id,
                    current_directory: parent.current_directory,
                },
                turn,
                parent.id,
                path,
            )
            .await
            .map(snapshot)
    }

    async fn delete_subagent_session(&self, session: SwarmSession) -> TalosResult<()> {
        let record = load_bound_record(&self.sessions, &session).await?;
        self.sessions
            .delete_subagent_session(record)
            .await
            .map(|_| ())
    }

    async fn set_member_model(
        &self,
        session: &SwarmSession,
        model: &ModelSelection,
    ) -> TalosResult<Option<SwarmSession>> {
        let record = load_bound_record(&self.sessions, session).await?;
        self.sessions
            .patch_session(
                record,
                SessionPatch {
                    conf: Some(SessionConfigOverridePolicy::single_model_selection_conf(
                        model,
                    )),
                    ..Default::default()
                },
            )
            .await
            .map(|record| record.map(snapshot))
    }

    async fn resolve_working_directory(
        &self,
        session: &SwarmSession,
    ) -> TalosResult<Option<PathBuf>> {
        let record = load_bound_record(&self.sessions, session).await?;
        self.sessions.resolve_working_directory(&record).await
    }

    async fn run_worktree_command(
        &self,
        session: &SwarmSession,
        command: WorktreeCommand,
        operation_id: String,
    ) -> TalosResult<WorktreeResult> {
        let mut record = load_bound_record(&self.sessions, session).await?;
        record
            .current_directory
            .clone_from(&session.current_directory);
        self.sessions
            .run_worktree_command(&record, command, operation_id)
            .await
    }
}

#[async_trait]
impl SwarmTimelinePort for TimelineEventService {
    async fn get_active_turn(&self, id: &str) -> TalosResult<Option<String>> {
        Self::get_active_turn(self, id)
            .await
            .map(|active| active.map(|item| item.identity.turn_id))
    }

    async fn get_latest_terminal_event(&self, id: &str) -> TalosResult<Option<AgentEvent>> {
        Self::get_latest_terminal_event(self, id)
            .await
            .map(|event| event.map(|item| item.event))
    }

    async fn publish_notice(&self, notice: TimelineSystemNotice) -> TalosResult<()> {
        Self::publish_notice(self, notice).await.map(|_| ())
    }
}
