//! Public `TalosService` facade for Swarm installation, lifecycle, tools, and RPCs.

use std::sync::Arc;

use talos_agent_swarm::ports::SwarmRuntimePorts;
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    SwarmBoardListRequest, SwarmBoardListResponse, SwarmCancelRequest, SwarmCancelResponse,
    SwarmConfirmRequest, SwarmConfirmResponse, SwarmGetRequest, SwarmGetResponse, SwarmListRequest,
    SwarmListResponse, SwarmMemberModelRequest, SwarmMemberModelResponse,
    SwarmMessageMemberRequest, SwarmMessageMemberResponse, SwarmResumeRequest, SwarmResumeResponse,
    SwarmStartRequest, SwarmStartResponse,
};

use crate::service::{ServiceResult, TalosService};
use crate::swarm::SwarmService;
use crate::Actor;
use talos_agent_api::{SubmitTurnInput, SubmitTurnInputRequest};
use talos_store::session::SessionRecord;
#[cfg(test)]
use talos_types::{SwarmControlResult, SwarmToolRequest, SwarmToolRole};

impl TalosService {
    pub(crate) fn installed_swarm(&self) -> Option<Arc<SwarmService>> {
        self.swarm.get().and_then(std::sync::Weak::upgrade)
    }

    pub(crate) async fn load_turn_input_session(
        &self,
        actor: &Actor,
        request: &SubmitTurnInputRequest,
    ) -> ServiceResult<SessionRecord> {
        let session_id = &request.identity.session_id;
        match (&request.input, self.installed_swarm()) {
            (SubmitTurnInput::UserActionResponse { .. }, Some(swarm)) => {
                match self.access.load_session(actor, session_id).await {
                    Ok(primary) => Ok(primary),
                    Err(err) if err.is_code(ErrorCode::InvalidRequest) => {
                        let record = self.access.load_history_session(actor, session_id).await?;
                        let talos_types::SessionTreeIdentity::Subagent {
                            tree_root_session_id,
                            ..
                        } = &record.tree_identity
                        else {
                            return Err(err);
                        };
                        swarm
                            .ensure_member_binding(
                                &record.id,
                                &record.execution_node_id,
                                tree_root_session_id,
                                &actor.user_id,
                            )
                            .await?;
                        Ok(record)
                    }
                    Err(err) => Err(err),
                }
            }
            _ => self.access.load_session(actor, session_id).await,
        }
    }

    fn swarm_service(&self) -> ServiceResult<Arc<SwarmService>> {
        self.installed_swarm().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Session swarm has not been installed on this owner.",
            )
        })
    }

    /// Temporary compatibility ports for the current embedded product Turn owner.
    /// Building and running the Swarm engine is the Worker's responsibility.
    pub fn embedded_swarm_ports(&self) -> SwarmRuntimePorts {
        SwarmRuntimePorts {
            sessions: Arc::new(crate::swarm::bridge::EmbeddedSwarmSessions {
                access: self.access.clone(),
                sessions: self.sessions.clone(),
            }),
            turns: Arc::new(crate::turn::swarm_bridge::EmbeddedSwarmTurns {
                turns: self.turns.clone(),
                sessions: self.sessions.clone(),
            }),
            timeline: self.events.event_service_arc(),
            max_active_subagent_turns: self.turns.max_active_subagent_turns(),
        }
    }

    pub fn bind_embedded_swarm(&self, runtime: &Arc<SwarmService>) -> ServiceResult<()> {
        self.swarm.set(Arc::downgrade(runtime)).map_err(|_| {
            TalosError::new(ErrorCode::Conflict, "Embedded Swarm is already bound.")
        })?;
        let _ = self.turns.swarm.set(Arc::downgrade(runtime));
        Ok(())
    }

    /// Gracefully stops and joins the `SwarmReconciler` background task.
    #[cfg(test)]
    pub(crate) async fn shutdown_session_swarm(&self) {
        if let Some(swarm) = self.installed_swarm() {
            swarm.shutdown().await;
        }
    }

    #[cfg(test)]
    pub(crate) async fn swarm_tool_role(&self, session_id: &str) -> ServiceResult<SwarmToolRole> {
        let Some(swarm) = self.installed_swarm() else {
            return Ok(SwarmToolRole::Hidden);
        };
        swarm.tool_role(session_id).await
    }

    #[cfg(test)]
    pub(crate) async fn execute_swarm_tool(
        &self,
        request: SwarmToolRequest,
    ) -> ServiceResult<SwarmControlResult> {
        self.swarm_service()?.execute_tool(request).await
    }

    pub async fn start_swarm(
        &self,
        actor: &Actor,
        request: SwarmStartRequest,
    ) -> ServiceResult<SwarmStartResponse> {
        self.swarm_service()?.start(actor, request).await
    }

    pub async fn confirm_swarm(
        &self,
        actor: &Actor,
        request: SwarmConfirmRequest,
    ) -> ServiceResult<SwarmConfirmResponse> {
        self.swarm_service()?.confirm(actor, request).await
    }

    pub async fn list_session_swarms(
        &self,
        actor: &Actor,
        request: SwarmListRequest,
    ) -> ServiceResult<SwarmListResponse> {
        let Some(swarm) = self.installed_swarm() else {
            // Preserve the access check even when this host cannot serve the board.
            self.access
                .load_session(actor, &request.coordinator_session_id)
                .await?;
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "No Swarm execution owner is connected to this entry.",
            ));
        };
        swarm.list_for_session(actor, request).await
    }

    pub async fn get_swarm(
        &self,
        actor: &Actor,
        request: SwarmGetRequest,
    ) -> ServiceResult<SwarmGetResponse> {
        self.swarm_service()?.get(actor, request).await
    }

    pub async fn list_swarm_board(
        &self,
        actor: &Actor,
        request: SwarmBoardListRequest,
    ) -> ServiceResult<SwarmBoardListResponse> {
        self.swarm_service()?.list_board(actor, request).await
    }

    pub async fn message_swarm_member(
        &self,
        actor: &Actor,
        request: SwarmMessageMemberRequest,
    ) -> ServiceResult<SwarmMessageMemberResponse> {
        self.swarm_service()?.message_member(actor, request).await
    }

    pub async fn switch_swarm_member_model(
        &self,
        actor: &Actor,
        request: SwarmMemberModelRequest,
    ) -> ServiceResult<SwarmMemberModelResponse> {
        self.swarm_service()?
            .switch_member_model(actor, request)
            .await
    }

    pub async fn cancel_swarm(
        &self,
        actor: &Actor,
        request: SwarmCancelRequest,
    ) -> ServiceResult<SwarmCancelResponse> {
        self.swarm_service()?.cancel(actor, request).await
    }

    pub async fn resume_swarm(
        &self,
        actor: &Actor,
        request: SwarmResumeRequest,
    ) -> ServiceResult<SwarmResumeResponse> {
        self.swarm_service()?.resume(actor, request).await
    }
}
