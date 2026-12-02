use super::*;

impl AgentHarnessRpcAdapter {
    pub(super) async fn manage_native_session_owned(
        &self,
        params: agent_protocol::AgentNativeSessionParams,
        coordinator: &str,
    ) -> TalosResult<talos_agent_api::AgentNativeSessionResult> {
        let (ownership, reservation, harness) = self
            .prepare_maintenance(
                &params.session,
                coordinator,
                &params.expected_history_cursor,
            )
            .await?;
        // Transport cancellation drops only the JoinHandle. The actual operation keeps
        // maintenance and ownership reserved until its Harness lifecycle has settled.
        tokio::spawn(async move {
            let _ownership = ownership;
            let result = harness.manage_native_session(params).await;
            if result
                .as_ref()
                .is_err_and(|error| error.is_code(ErrorCode::RunCleanupUnconfirmed))
            {
                reservation.retain_for_host_recovery();
            }
            result
        })
        .await
        .map_err(|error| {
            TalosError::internal_with_source("Native Session maintenance task stopped", error)
        })?
    }

    pub(super) async fn manage_native_session_request(
        &self,
        request: pb::ManageNativeSessionRequest,
    ) -> TalosResult<talos_agent_api::AgentNativeSessionResult> {
        let session = self.state_context(request.auth, request.session)?;
        let coordinator = self.coordinator_id(request.caller.as_ref(), &session)?;
        let params = agent_protocol::AgentNativeSessionParams {
            session,
            working_directory: request.working_directory.map(std::path::PathBuf::from),
            expected_history_cursor: agent_protocol::execution_state_pb::decode_history_cursor(
                request
                    .expected_history_cursor
                    .ok_or_else(invalid_request)?,
            )?,
            command: agent_protocol::native_session_pb::decode_command(
                request.command.ok_or_else(invalid_request)?,
            )?,
        };
        self.manage_native_session_owned(params, coordinator).await
    }
}
