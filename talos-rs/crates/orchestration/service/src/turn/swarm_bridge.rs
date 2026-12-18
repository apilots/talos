//! Bridge to the current Turn owner, preserving the shared admission and projection
//! contracts without exposing the product Turn service to Swarm policy.

use super::{await_admission, TurnService};
use crate::swarm::turn_port::{SwarmActiveTurn, SwarmTurnPort};
use async_trait::async_trait;
use talos_agent_api::AgentInterruptOutcome;
use talos_error::TalosResult;
use talos_store::session::{AgentActiveTurnRecord, SessionRecord};
use talos_types::{AgentPath, AgentUserContent, AgentUserInput, StartTurnRequest};

fn active_snapshot(active: AgentActiveTurnRecord) -> SwarmActiveTurn {
    SwarmActiveTurn {
        turn_id: active.identity.turn_id,
        state: active.state,
        cancellation_requested: active.cancellation_requested,
        action_id: active.current_action_id,
    }
}

#[async_trait]
impl SwarmTurnPort for TurnService {
    fn validate_depth(&self, path: &AgentPath) -> TalosResult<()> {
        self.validate_subagent_depth(path)
    }

    async fn ensure_agent_available(&self, session: &SessionRecord) -> TalosResult<()> {
        self.validate_subagent_agent(
            &session.agent_id,
            &session.user_id,
            &session.execution_node_id,
        )
        .await
    }

    async fn read_active_turn(&self, session_id: &str) -> TalosResult<Option<SwarmActiveTurn>> {
        Ok(self
            .canonical_active_turn(session_id)
            .await?
            .map(active_snapshot))
    }

    async fn refresh_active_turn(
        &self,
        session: &SessionRecord,
    ) -> TalosResult<Option<SwarmActiveTurn>> {
        Ok(TurnService::refresh_active_turn(self, session)
            .await?
            .map(active_snapshot))
    }

    async fn settle_pending_if_idle(&self, session_id: &str) -> TalosResult<()> {
        TurnService::settle_pending_if_idle(self, session_id).await
    }

    async fn start_turn(&self, session: &SessionRecord, prompt: String) -> TalosResult<String> {
        let owner = self.clone();
        let record = session.clone();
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
        await_admission(self.track_admission()?, async move {
            owner
                .submit_subagent_turn_owned(record, request, agent_id)
                .await
        })
        .await
        .map(|accepted| accepted.turn_id)
    }

    async fn message_turn(
        &self,
        session: &SessionRecord,
        turn_id: &str,
        message: String,
    ) -> TalosResult<()> {
        self.submit_subagent_message(
            session.clone(),
            turn_id.to_owned(),
            session.agent_id.clone(),
            message,
        )
        .await
    }

    async fn interrupt_turn(
        &self,
        session: &SessionRecord,
        turn_id: &str,
    ) -> TalosResult<AgentInterruptOutcome> {
        self.interrupt_canonical_turn(session, turn_id).await
    }
}
