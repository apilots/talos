use super::ResourceAccessService;
use talos_agent_api::{AgentNativeSessionCommand, AgentNativeSessionResult};
use talos_error::TalosResult;
use talos_store::session::SessionRecord;

impl ResourceAccessService {
    pub(crate) async fn manage_native_session(
        &self,
        session: SessionRecord,
        command: AgentNativeSessionCommand,
    ) -> TalosResult<AgentNativeSessionResult> {
        let session = self.sessions.prepare_execution(&session).await?;
        let expected_history_cursor = self.sessions.ensure_worker_idle(&session).await?;
        let working_directory = self.sessions.resolve_working_directory(&session).await?;
        let context = self.sessions.build_agent_session_context(&session).await?;
        self.coordinator
            .manage_native_session(agent_protocol::AgentNativeSessionParams {
                session: context,
                working_directory,
                expected_history_cursor,
                command,
            })
            .await
    }
}
