use talos_agent_api::{SessionActiveTurnResponse, SessionHistoryResponse};
use talos_error::TalosResult;
use talos_service::Actor;
use talos_types::{
    SessionActiveTurnRequest, SessionClearRequest, SessionClearResponse, SessionCloseRequest,
    SessionCloseResponse, SessionCompactRequest, SessionCompactResponse, SessionDeleteRequest,
    SessionDeleteResponse, SessionForkRequest, SessionGetRequest, SessionGetResponse,
    SessionHistoryRequest, SessionInfo, SessionListRequest, SessionListResponse,
    SessionPatchRequest, SessionRebuildViewRequest, SessionRebuildViewResponse,
    SessionUpdateResponse,
};

use crate::{require_non_empty, ServiceGateway};

impl ServiceGateway {
    pub(crate) async fn list_sessions(
        &self,
        actor: &Actor,
        request: SessionListRequest,
    ) -> TalosResult<SessionListResponse> {
        self.service.list_sessions(actor, request).await
    }

    pub(crate) async fn get_session(
        &self,
        actor: &Actor,
        request: SessionGetRequest,
    ) -> TalosResult<SessionGetResponse> {
        let session = self
            .service
            .get_session_with_options(actor, request)
            .await?;
        Ok(SessionGetResponse { session })
    }

    pub(crate) async fn get_session_history(
        &self,
        actor: &Actor,
        request: SessionHistoryRequest,
    ) -> TalosResult<SessionHistoryResponse> {
        self.service.get_session_history(actor, request).await
    }

    pub(crate) async fn get_active_turn(
        &self,
        actor: &Actor,
        request: SessionActiveTurnRequest,
    ) -> TalosResult<SessionActiveTurnResponse> {
        self.service
            .get_active_turn(actor, &request.session_id)
            .await
    }

    pub(crate) async fn patch_session(
        &self,
        actor: &Actor,
        request: SessionPatchRequest,
    ) -> TalosResult<SessionUpdateResponse> {
        require_non_empty(&request.session_id, "session_id")?;
        let session_id = request.session_id.clone();
        let session = self
            .service
            .patch_session(actor, &session_id, request.into_patch())
            .await?;
        Ok(SessionUpdateResponse { session })
    }

    pub(crate) async fn close_session(
        &self,
        actor: &Actor,
        request: SessionCloseRequest,
    ) -> TalosResult<SessionCloseResponse> {
        self.service
            .close_session(actor, &request.session_id)
            .await?;
        Ok(SessionCloseResponse { success: true })
    }

    pub(crate) async fn delete_session(
        &self,
        actor: &Actor,
        request: SessionDeleteRequest,
    ) -> TalosResult<SessionDeleteResponse> {
        self.service
            .delete_session(actor, &request.session_id)
            .await
            .map(|success| SessionDeleteResponse { success })
    }

    pub(crate) async fn compact_session(
        &self,
        actor: &Actor,
        request: SessionCompactRequest,
    ) -> TalosResult<SessionCompactResponse> {
        let session = self
            .service
            .compact_session(actor, &request.session_id)
            .await?;
        Ok(SessionCompactResponse { session })
    }

    pub(crate) async fn clear_session(
        &self,
        actor: &Actor,
        request: SessionClearRequest,
    ) -> TalosResult<SessionClearResponse> {
        let session = self
            .service
            .clear_session(actor, &request.session_id)
            .await?;
        Ok(SessionClearResponse { session })
    }

    pub(crate) async fn fork_session(
        &self,
        actor: &Actor,
        request: SessionForkRequest,
    ) -> TalosResult<SessionInfo> {
        require_non_empty(&request.session_id, "Session ID")?;
        require_non_empty(&request.at_turn_id, "Turn ID")?;
        require_non_empty(&request.request_id, "Fork request ID")?;
        self.service.fork_session(actor, request).await
    }

    pub(crate) async fn rebuild_session_view(
        &self,
        actor: &Actor,
        request: SessionRebuildViewRequest,
    ) -> TalosResult<SessionRebuildViewResponse> {
        let session = self
            .service
            .rebuild_session_view(actor, &request.session_id)
            .await?;
        Ok(SessionRebuildViewResponse { session })
    }
}
