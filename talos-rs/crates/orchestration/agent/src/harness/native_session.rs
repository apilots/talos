use std::sync::Arc;
use std::time::Duration;

use agent_protocol::AgentNativeSessionParams;
use talos_agent_api::AgentNativeSessionResult;
use talos_error::{ErrorCode, TalosError};
use talos_run_control::{ActiveRunControl, RunTaskCompletion, RunTermination};
use tokio::sync::oneshot;

use super::settlement::{cleanup_confirmed, cleanup_error, spawn_error};
use super::{Harness, RUN_CANCELLATION_POLICY, RUN_COMPLETION_TIMEOUT};
use crate::{AgentOperationControl, AgentProvider, AgentResult, AgentSession};

const MANAGEMENT_TIMEOUT: Duration = Duration::from_secs(30);

/// A dropped caller cannot release admission while native work is still running.
struct ManagementReservation<P: AgentProvider> {
    harness: Harness<P>,
    session_id: String,
    operation_id: String,
    control: Arc<ActiveRunControl>,
}

impl<P: AgentProvider> Drop for ManagementReservation<P> {
    fn drop(&mut self) {
        self.harness.keep_session_cleanup_pending(
            &self.session_id,
            &self.operation_id,
            self.control.clone(),
        );
    }
}

impl<P: AgentProvider> Harness<P> {
    pub(super) async fn manage_native_session(
        &self,
        params: AgentNativeSessionParams,
    ) -> AgentResult<AgentNativeSessionResult> {
        self.validate_agent_id(&params.session.agent_id)?;
        let session_id = params.session.session_id.clone();
        let (operation_id, control, _) = self.reserve_session_operation(&session_id, None)?;
        let reservation = ManagementReservation {
            harness: self.clone(),
            session_id,
            operation_id,
            control,
        };
        let (send, receive) = oneshot::channel();
        // The owning operation continues after transport cancellation. Shutdown sees
        // the same registered control and cannot admit another operation over it.
        tokio::spawn(async move {
            let result = reservation
                .harness
                .run_native_management(&params, &reservation)
                .await;
            let _ = send.send(result);
        });
        receive.await.map_err(|error| {
            TalosError::from_source(ErrorCode::RunCleanupUnconfirmed,
                "Native Session management stopped before confirming cleanup; host recovery is required", error)
        })?
    }

    async fn run_native_management(
        &self,
        params: &AgentNativeSessionParams,
        reservation: &ManagementReservation<P>,
    ) -> AgentResult<AgentNativeSessionResult> {
        let result = async {
            self.inner
                .execution_store
                .initialize_session(&params.session)
                .await?;
            let state = self
                .inner
                .execution_store
                .execution_state(&params.session)
                .await?;
            if state
                .as_ref()
                .is_some_and(|state| state.active_turn.is_some())
            {
                return Err(TalosError::new(
                    ErrorCode::ActiveTurnRunning,
                    "Native Session management requires an idle Talos Session",
                ));
            }
            let cursor = state.map_or_else(Default::default, |state| state.history_cursor);
            if cursor != params.expected_history_cursor {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Native Session management does not match the Worker history cursor",
                ));
            }
            let cached = self
                .session(params.session.clone(), &reservation.control)
                .await?;
            let session = cached.session.clone();
            let params = params.clone();
            let control = AgentOperationControl::from_run_control(&reservation.control);
            let task = reservation
                .control
                .tasks()
                .spawn(move |_| async move {
                    RunTaskCompletion::Confirmed(session.manage_native(params, control).await)
                })
                .map_err(spawn_error)?;
            match tokio::time::timeout(MANAGEMENT_TIMEOUT, task).await {
                Ok(result) => result.map_err(|error| {
                    TalosError::internal_with_source(
                        "Native Session management task stopped",
                        error,
                    )
                })?,
                Err(_) => Err(TalosError::new(
                    ErrorCode::Timeout,
                    "Native Session management timed out; inspect native state before retrying",
                )),
            }
        }
        .await;
        let termination = if result.is_ok() {
            RunTermination::Completed {
                timeout: RUN_COMPLETION_TIMEOUT,
            }
        } else {
            RunTermination::Cancelled {
                policy: RUN_CANCELLATION_POLICY,
            }
        };
        let settlement = reservation.control.settle(termination).await;
        if !cleanup_confirmed(&settlement) {
            if let Err(error) = &result {
                talos_logging::report_error(error);
            }
            return Err(cleanup_error(&settlement));
        }
        self.remove_session_operation(&reservation.session_id, &reservation.operation_id);
        result
    }
}
