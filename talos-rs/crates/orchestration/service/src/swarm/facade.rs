//! Public `TalosService` facade for Swarm installation, lifecycle, tools, and RPCs.

use std::sync::Arc;

use talos_agent_store::swarm::SwarmStore;
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    SwarmBoardListRequest, SwarmBoardListResponse, SwarmCancelRequest, SwarmCancelResponse,
    SwarmConfirmRequest, SwarmConfirmResponse, SwarmControlResult, SwarmGetRequest,
    SwarmGetResponse, SwarmListRequest, SwarmListResponse, SwarmMemberModelRequest,
    SwarmMemberModelResponse, SwarmMessageMemberRequest, SwarmMessageMemberResponse,
    SwarmResumeRequest, SwarmResumeResponse, SwarmStartRequest, SwarmStartResponse,
    SwarmToolRequest, SwarmToolRole,
};

use crate::service::{ServiceResult, TalosService};
use crate::swarm::SwarmService;
use crate::Actor;
use talos_agent_api::{SubmitTurnInput, SubmitTurnInputRequest};
use talos_store::session::SessionRecord;

impl TalosService {
    pub(crate) fn installed_swarm(&self) -> Option<Arc<SwarmService>> {
        self.swarm.get().cloned()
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
                        self.access
                            .load_swarm_member_session(actor, session_id, swarm.store())
                            .await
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

    /// Installs durable Swarm storage and starts the event-driven `SwarmReconciler`.
    pub fn install_session_swarm(&self, store: Arc<SwarmStore>) -> ServiceResult<()> {
        let service = SwarmService::new_executing(
            store,
            self.access.coordinator_arc(),
            self.access.clone(),
            self.sessions.clone(),
            self.turns.clone(),
            self.events.event_service_arc(),
            self.turns.max_active_subagent_turns(),
        )?;
        self.attach_swarm(service)
    }

    /// Installs Swarm definition/query support without starting background execution tasks.
    pub fn install_session_swarm_definitions(&self, store: Arc<SwarmStore>) -> ServiceResult<()> {
        let service = SwarmService::new_definitions_only(
            store,
            self.access.coordinator_arc(),
            self.access.clone(),
            self.sessions.clone(),
            self.turns.clone(),
            self.events.event_service_arc(),
            self.turns.max_active_subagent_turns(),
        );
        self.attach_swarm(service)
    }

    fn attach_swarm(&self, service: Arc<SwarmService>) -> ServiceResult<()> {
        self.swarm.set(service.clone()).map_err(|_| {
            TalosError::new(ErrorCode::Conflict, "Session swarm is already installed.")
        })?;
        // Turn settlement observes Swarm without retaining the runtime that owns it.
        let _ = self.turns.swarm.set(Arc::downgrade(&service));
        Ok(())
    }

    /// Gracefully stops and joins the `SwarmReconciler` background task.
    pub async fn shutdown_session_swarm(&self) {
        if let Some(swarm) = self.installed_swarm() {
            swarm.shutdown().await;
        }
    }

    pub async fn swarm_tool_role(&self, session_id: &str) -> ServiceResult<SwarmToolRole> {
        let Some(swarm) = self.installed_swarm() else {
            return Ok(SwarmToolRole::Hidden);
        };
        swarm.tool_role(session_id).await
    }

    pub async fn execute_swarm_tool(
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
        self.swarm_service()?.list_for_session(actor, request).await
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
