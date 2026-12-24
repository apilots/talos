//! Product consumption of the execution runtime's retained title proposal and actual usage.
use super::TurnService;
use talos_error::TalosResult;
use talos_store::session::SessionRecord;

impl TurnService {
    pub(super) async fn consume_execution_title(
        &self,
        session: &SessionRecord,
        fact: &crate::timeline::delivery::PendingEffect,
    ) -> TalosResult<()> {
        if !fact.completed {
            return Ok(());
        }
        let context = self
            .execution
            .sessions
            .build_agent_session_context(session)
            .await?;
        let result = self
            .execution
            .generate_session_title(agent_protocol::AgentSessionTitleParams {
                // Execution store deduplicates live completion and recovery after an interrupted call.
                mode: agent_protocol::AgentSessionTitleMode::Generate,
                session: context,
                identity: fact.identity.clone(),
            })
            .await;
        let result = match result {
            Ok(Some(result)) => result,
            Ok(None) => return Ok(()),
            Err(error)
                if matches!(
                    error.error_code(),
                    talos_error::ErrorCode::SessionNotFound
                        | talos_error::ErrorCode::PermissionDenied
                        | talos_error::ErrorCode::InvalidRequest
                ) =>
            {
                self.execution
                    .report_settlement_warning(fact, error)
                    .await?;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if let agent_protocol::AgentSessionTitleOutcome::Failed { error } = result.outcome {
            self.execution
                .publish_settlement_warning(fact, error)
                .await?;
        }
        Ok(())
    }
}
