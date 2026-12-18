//! Bridge to the current Turn owner, preserving the shared admission and projection
//! contracts without exposing the product Turn service to Swarm policy.

use super::{await_admission, TurnService};
use crate::session::SessionService;
use crate::swarm::bridge::load_bound_record;
use async_trait::async_trait;
use std::sync::Arc;
use talos_agent_api::AgentInterruptOutcome;
use talos_agent_swarm::{ports::SwarmSession, SwarmActiveTurn, SwarmTurnPort};
use talos_error::TalosResult;
use talos_store::session::AgentActiveTurnRecord;
use talos_types::{AgentPath, AgentUserContent, AgentUserInput, StartTurnRequest};

fn active_snapshot(active: AgentActiveTurnRecord) -> SwarmActiveTurn {
    SwarmActiveTurn {
        turn_id: active.identity.turn_id,
        state: active.state,
        cancellation_requested: active.cancellation_requested,
        action_id: active.current_action_id,
    }
}

pub(crate) struct EmbeddedSwarmTurns {
    pub(crate) turns: TurnService,
    pub(crate) sessions: Arc<SessionService>,
}

#[async_trait]
impl SwarmTurnPort for EmbeddedSwarmTurns {
    fn validate_depth(&self, path: &AgentPath) -> TalosResult<()> {
        self.turns.validate_subagent_depth(path)
    }

    async fn ensure_agent_available(&self, session: &SwarmSession) -> TalosResult<()> {
        self.turns
            .validate_subagent_agent(
                &session.agent_id,
                &session.user_id,
                &session.execution_node_id,
            )
            .await
    }

    async fn read_active_turn(&self, session_id: &str) -> TalosResult<Option<SwarmActiveTurn>> {
        Ok(self
            .turns
            .canonical_active_turn(session_id)
            .await?
            .map(active_snapshot))
    }

    async fn refresh_active_turn(
        &self,
        session: &SwarmSession,
    ) -> TalosResult<Option<SwarmActiveTurn>> {
        Ok(self
            .turns
            .refresh_active_turn(&load_bound_record(&self.sessions, session).await?)
            .await?
            .map(active_snapshot))
    }

    async fn settle_pending_if_idle(&self, session_id: &str) -> TalosResult<()> {
        self.turns.settle_pending_if_idle(session_id).await
    }

    async fn start_turn(&self, session: &SwarmSession, prompt: String) -> TalosResult<String> {
        let owner = self.turns.clone();
        let record = load_bound_record(&self.sessions, session).await?;
        let request = StartTurnRequest {
            agent_id: None,
            git_placement: None,
            node_id: None,
            session_id: record.id.clone(),
            input: AgentUserInput {
                content: vec![AgentUserContent::Text { text: prompt }],
            },
            model_selection: None,
            user_permission_mode: None,
            project_id: None,
            current_directory: None,
            client_request_id: None,
        };
        let agent_id = record.agent_id.clone();
        await_admission(self.turns.track_admission()?, async move {
            owner
                .submit_subagent_turn_owned(record, request, agent_id)
                .await
        })
        .await
        .map(|accepted| accepted.turn_id)
    }

    async fn message_turn(
        &self,
        session: &SwarmSession,
        turn_id: &str,
        message: String,
    ) -> TalosResult<()> {
        self.turns
            .submit_subagent_message(
                load_bound_record(&self.sessions, session).await?,
                turn_id.to_owned(),
                session.agent_id.clone(),
                message,
            )
            .await
    }

    async fn interrupt_turn(
        &self,
        session: &SwarmSession,
        turn_id: &str,
    ) -> TalosResult<AgentInterruptOutcome> {
        self.turns
            .interrupt_canonical_turn(&load_bound_record(&self.sessions, session).await?, turn_id)
            .await
    }
}
