//! Owner operations use the authenticated Session binding, independent of the role socket.
use crate::Gateway;
use talos_error::TalosResult;
use talos_service::Actor;
use talos_types::swarm::{
    BoardPage, SwarmBoardListRequest, SwarmDecideRequest, SwarmGetRequest, SwarmListRequest,
    SwarmListResponse, SwarmStartRequest, TaskSnapshot,
};

impl Gateway {
    pub async fn start_swarm(
        &self,
        actor: &Actor,
        request: SwarmStartRequest,
    ) -> TalosResult<TaskSnapshot> {
        self.service.start_swarm(actor, request).await
    }

    pub async fn list_swarms(
        &self,
        actor: &Actor,
        request: SwarmListRequest,
    ) -> TalosResult<SwarmListResponse> {
        self.service.list_swarms(actor, &request.session_id).await
    }

    pub async fn get_swarm(
        &self,
        actor: &Actor,
        request: SwarmGetRequest,
    ) -> TalosResult<TaskSnapshot> {
        self.service
            .swarm_task(actor, &request.session_id, &request.task_id)
            .await
    }

    pub async fn list_swarm_board(
        &self,
        actor: &Actor,
        request: SwarmBoardListRequest,
    ) -> TalosResult<BoardPage> {
        self.service
            .swarm_board_page(actor, &request.session_id, &request.task_id, request.page)
            .await
    }

    pub async fn decide_swarm(
        &self,
        actor: &Actor,
        request: SwarmDecideRequest,
    ) -> TalosResult<TaskSnapshot> {
        self.service
            .decide_swarm_plan(actor, &request.session_id, &request.decision)
            .await
    }
}
