//! Product consumption and retained title generation over authoritative execution history.

use agent_protocol::{AgentSessionTitleOutcome, AgentSessionTitleParams, AgentSessionTitleResult};
use talos_error::{ErrorCode, TalosResult};
use talos_store::session::SessionBinding;

use super::{session_instance_key, TurnService};
use talos_harness::execution_unavailable;

impl TurnService {
    pub(crate) async fn generate_session_title(
        &self,
        mut params: AgentSessionTitleParams,
    ) -> TalosResult<Option<AgentSessionTitleResult>> {
        if params.session.session_kind == talos_types::SessionKind::Primary {
            return Ok(None);
        }
        params.session = self.core.validate_local_session(params.session, false)?;
        self.core.ensure_active()?;
        self.core
            .session_gate
            .check_session_identity(&params.session)?;
        let request = async {
            #[cfg(any(test, feature = "test-support"))]
            if let Some(faults) = &self.core.test_faults {
                if let Some(error) = faults.take_title_fault() {
                    return Err(error);
                }
            }
            let store = self
                .core
                .execution_store
                .as_ref()
                .ok_or_else(execution_unavailable)?;
            let harness = self.core.harness(&session_instance_key(&params.session));
            if let Err(error) = &harness {
                if error.is_code(ErrorCode::ResourceNotFound)
                    || error.is_code(ErrorCode::ServiceUnavailable)
                {
                    params.session = store
                        .saved_session(&params.session)
                        .await?
                        .ok_or_else(|| error.clone())?;
                    return store.read_session_title(&params).await;
                }
                return Err(error.clone());
            }
            let harness = harness?;
            params.session = store
                .saved_session(&params.session)
                .await?
                .unwrap_or(params.session);
            crate::sessions::title::retain_session_title(
                store,
                &self.title_locks,
                &params,
                || async {
                    if params.session.provider_kind == talos_types::AgentProviderKind::Pi {
                        return crate::sessions::title::from_user_input(store, &params).await;
                    }
                    if harness.capabilities().native_sessions {
                        return Ok(harness
                            .native_session_title(params.session.clone())
                            .await?
                            .map(|title| AgentSessionTitleResult {
                                outcome: AgentSessionTitleOutcome::Generated { title },
                                model_usage: None,
                            }));
                    }
                    let (Some(config), Some(router)) =
                        (self.core.config.as_ref(), self.llm_provider_router.as_ref())
                    else {
                        return Ok(None);
                    };
                    crate::sessions::title::generate_title(config, router, store, &params).await
                },
            )
            .await
        };
        tokio::select! {
            biased;
            _ = self.core.stopped.cancelled() => Err(execution_unavailable()),
            result = request => result,
        }
    }
}

impl TurnService {
    pub(super) async fn consume_execution_title(
        &self,
        session: &SessionBinding,
        fact: &crate::timeline::delivery::PendingEffect,
    ) -> TalosResult<()> {
        if !fact.completed || session.session_kind == talos_types::SessionKind::Primary {
            return Ok(());
        }
        let context = self.sessions.build_agent_session_context(session).await?;
        let result = self
            .generate_session_title(AgentSessionTitleParams {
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
                    ErrorCode::SessionNotFound
                        | ErrorCode::PermissionDenied
                        | ErrorCode::InvalidRequest
                ) =>
            {
                self.report_settlement_warning(fact, error).await?;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if let AgentSessionTitleOutcome::Failed { error } = result.outcome {
            self.publish_settlement_warning(fact, error).await?;
        }
        Ok(())
    }
}
