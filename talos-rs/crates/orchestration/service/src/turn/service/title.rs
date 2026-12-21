//! Product consumption of the target Worker's retained title proposal and actual usage.
use super::*;

impl TurnService {
    pub(super) async fn consume_worker_title(
        &self,
        session: &SessionRecord,
        fact: &talos_store::session::SettlementReceipt,
    ) -> TalosResult<()> {
        if fact.stop_reason.is_none() {
            return Ok(());
        }
        let context = self
            .execution
            .sessions
            .build_agent_session_context(session)
            .await?;
        let harness = self.execution.coordinator.session_harness(&context).await?;
        let result = harness
            .generate_session_title(agent_protocol::AgentSessionTitleParams {
                // Worker deduplicates live completion and recovery after an interrupted call.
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
        if let Some(call) = result.model_usage {
            self.record_worker_model_usage(session, ModelUsageKind::Title, &[call])
                .await?;
        }
        if let agent_protocol::AgentSessionTitleOutcome::Failed { error } = result.outcome {
            self.execution
                .publish_settlement_warning(fact, error)
                .await?;
        }
        Ok(())
    }
}
