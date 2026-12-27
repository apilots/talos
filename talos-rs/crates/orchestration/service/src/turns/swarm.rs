//! Private assignments use the ordinary Harness admission, resource binder and
//! journal. Their events must never reach a public Session timeline.
use super::TurnService;
use agent_protocol::{
    AgentInterruptParams, AgentRunParams, AgentRunSettlement, AgentUserContentKind,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_harness::{AdmittedRun, Execution};
use talos_types::AgentProviderKind;

impl TurnService {
    pub(crate) fn accepts_swarm_dispatch(&self) -> bool {
        !self.delivery.is_stopping()
            && !self.core.is_management_only()
            && self.core.ensure_active().is_ok()
    }

    pub(crate) fn supports_swarm_input(&self, provider: AgentProviderKind) -> bool {
        self.accepts_swarm_dispatch()
            && self
                .core
                .harness(&talos_agent::ProviderInstanceKey::Shared(provider))
                .is_ok_and(|h| {
                    h.capabilities()
                        .rich_input
                        .contains(&AgentUserContentKind::SkillSelection)
                })
    }

    pub(crate) async fn run_swarm_member(&self, params: AgentRunParams) -> TalosResult<()> {
        let admission = self.delivery.track_admission()?;
        let identity = params.context.identity();
        let provider_kind = params.context.session.provider_kind;
        let _ownership = self.pin_session(&identity.session_id)?;
        let tracker = self.delivery.clone();
        let execution = Execution::new(
            self.core.clone(),
            self.queue.clone(),
            std::sync::Arc::new(move |run: AdmittedRun| {
                let (tx, rx) = tokio::sync::oneshot::channel();
                tracker.spawn(async move {
                    let mut events = run.events;
                    // The Store owns the final board publication in the same
                    // transaction as settlement. Do not forward partial output.
                    while events.recv().await.is_some() {}
                    let settlement = run.settlement.recv().await;
                    if let Ok(outcome) = &settlement {
                        run.cleanup_state.release(&run.identity, outcome).await;
                    }
                    let _ = tx.send(settlement);
                });
                Box::pin(std::future::ready(rx))
            }),
        );
        let completion = {
            let _gate = self
                .execution_gate
                .for_key(talos_types::LOCAL_COMPUTER_ID)
                .read_owned()
                .await;
            execution
                .start_with_hook(identity.clone(), async { Ok(params) }, None)
                .await?
        };
        drop(admission);
        let outcome = completion
            .await
            .map_err(|_| TalosError::internal("Lost Swarm member settlement."))??;
        if matches!(outcome, AgentRunSettlement::WaitingForInput { .. }) {
            // Never grant an approval through the coordinator or leave an
            // unreachable prompt waiting inside a private Session.
            let outcome = self
                .interrupt(AgentInterruptParams {
                    identity,
                    provider_kind,
                    bound_agent_id: None,
                })
                .await?;
            if matches!(
                outcome,
                talos_agent_api::AgentInterruptOutcome::CleanupUnconfirmed { .. }
            ) {
                return Err(TalosError::new(
                    ErrorCode::RunCleanupUnconfirmed,
                    "Swarm member is still stopping.",
                ));
            }
        }
        Ok(())
    }
}
