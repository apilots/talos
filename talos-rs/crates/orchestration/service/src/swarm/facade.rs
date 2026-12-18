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

macro_rules! route_swarm {
    ($($method:ident: $request:ty => $response:ty = $local:ident / $worker:ident,)*) => {
        $(
            pub async fn $method(&self, actor: &Actor, request: $request)
                -> ServiceResult<$response>
            {
                let session = self.access.load_session(actor, &request.coordinator_session_id).await?;
                self.sessions.ensure_execution_supported(&session.id).await?;
                self.sessions.ensure_execution_product_binding(&session).await?;
                if let Some(swarm) = self.installed_swarm().filter(|local| {
                    local.execution_node_id() == session.execution_node_id
                }) {
                    return swarm.$local(actor, request).await;
                }
                let (permit, worker) = self.active_worker_environment(
                    actor, Some(&session.execution_node_id)
                ).await?;
                // The Worker may call ordinary Turn admission on this Server;
                // do not retain a lifecycle read guard across that callback.
                drop(permit);
                worker.$worker(
                    agent_protocol::WorkerEnvironmentContext {
                        user_id: session.user_id,
                        username: actor.username.clone(),
                        workspace_id: Some(session.workspace_id),
                    },
                    request
                ).await
            }
        )*
    };
}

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
        match self.access.load_session(actor, session_id).await {
            Ok(primary) => Ok(primary),
            Err(err)
                if err.is_code(ErrorCode::InvalidRequest)
                    && matches!(&request.input, SubmitTurnInput::UserActionResponse { .. }) =>
            {
                let record = self.access.load_history_session(actor, session_id).await?;
                let talos_types::SessionTreeIdentity::Subagent {
                    tree_root_session_id,
                    ..
                } = &record.tree_identity
                else {
                    return Err(err);
                };
                if let Some(swarm) = self
                    .installed_swarm()
                    .filter(|swarm| swarm.execution_node_id() == record.execution_node_id)
                {
                    swarm
                        .ensure_member_binding(
                            &record.id,
                            &record.execution_node_id,
                            tree_root_session_id,
                            &actor.user_id,
                        )
                        .await?;
                } else {
                    self.check_worker_swarm_session(
                        actor,
                        &record,
                        tree_root_session_id,
                        Some(record.id.clone()),
                    )
                    .await?;
                }
                Ok(record)
            }
            Err(err) => Err(err),
        }
    }

    pub(crate) async fn check_worker_swarm_session(
        &self,
        actor: &Actor,
        record: &SessionRecord,
        coordinator: &str,
        member_id: Option<String>,
    ) -> ServiceResult<()> {
        let route = self
            .worker_environment(actor, Some(&record.execution_node_id))
            .await?;
        route
            .check_swarm_session(
                agent_protocol::WorkerEnvironmentContext {
                    user_id: record.user_id.clone(),
                    username: actor.username.clone(),
                    workspace_id: Some(record.workspace_id.clone()),
                },
                talos_types::SwarmSessionGuardRequest {
                    coordinator_session_id: coordinator.into(),
                    member_session_id: member_id,
                },
            )
            .await
    }

    #[cfg(test)]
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

    route_swarm!(
        start_swarm: SwarmStartRequest => SwarmStartResponse = start / start_swarm,
        confirm_swarm: SwarmConfirmRequest => SwarmConfirmResponse = confirm / confirm_swarm,
        list_session_swarms: SwarmListRequest => SwarmListResponse = list_for_session / list_swarms,
        get_swarm: SwarmGetRequest => SwarmGetResponse = get / get_swarm,
        list_swarm_board: SwarmBoardListRequest => SwarmBoardListResponse = list_board / list_swarm_board,
        message_swarm_member: SwarmMessageMemberRequest => SwarmMessageMemberResponse = message_member / message_swarm_member,
        switch_swarm_member_model: SwarmMemberModelRequest => SwarmMemberModelResponse = switch_member_model / switch_swarm_member_model,
        cancel_swarm: SwarmCancelRequest => SwarmCancelResponse = cancel / cancel_swarm,
        resume_swarm: SwarmResumeRequest => SwarmResumeResponse = resume / resume_swarm,
    );
}
