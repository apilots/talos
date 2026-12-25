use super::{start::await_admission, TurnService};
use crate::{Actor, ServiceResult, TalosService};
use talos_agent_api::AgentTurnRef;
use talos_error::{TalosError, TalosResult};
use talos_store::session::SessionRecord;
use talos_types::SessionInfo;

impl TalosService {
    pub async fn compact_session(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<SessionInfo> {
        let session = self.access.load_session(actor, session_id).await?;
        let ownership = self.turns.pin_session(session_id)?;
        let operation_id = uuid::Uuid::new_v4().simple().to_string();
        self.turns
            .compact_session(
                session,
                ownership,
                AgentTurnRef::new(session_id, format!("turn_{operation_id}")),
            )
            .await
    }
}

impl TurnService {
    pub(crate) async fn compact_session(
        &self,
        session: SessionRecord,
        ownership: Option<talos_run_control::SessionLease>,
        identity: AgentTurnRef,
    ) -> TalosResult<SessionInfo> {
        let service = self.clone();
        await_admission(self.execution.track_admission()?, async move {
            let _ownership = ownership;
            service.compact_session_owned(session, identity).await
        })
        .await
    }

    async fn compact_session_owned(
        &self,
        session: SessionRecord,
        identity: AgentTurnRef,
    ) -> TalosResult<SessionInfo> {
        let session_id = session.id.clone();
        self.reconcile_session_on_acquisition(&session_id).await?;
        let sessions = &self.execution.sessions;
        let outcome = self
            .execution
            .compact(identity.clone(), async move {
                sessions.build_agent_context(&session, identity).await
            })
            .await?;
        let settlement = self.recover_pending_settlements(&session_id).await;
        if let Err(error) = outcome {
            if let Err(settlement_error) = settlement {
                talos_logging::report_error(&settlement_error);
            }
            return Err(error);
        }
        settlement?;
        let record = self
            .execution
            .sessions
            .load_record(&session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::SessionNotFound,
                    "Session is unavailable.",
                )
            })?;
        self.execution.sessions.session_info(&record).await
    }
}
