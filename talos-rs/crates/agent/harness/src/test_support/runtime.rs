use agent_protocol::*;
use std::sync::{Arc, Mutex};
use talos_error::{TalosError, TalosResult};
/// Select one admission or title-delivery fault; consuming it restores healthy delivery.
#[derive(Default)]
#[cfg_attr(not(test), allow(dead_code))]
pub enum AdmissionFault {
    #[default]
    None,
    BeforeCommit,
    AfterCommit,
    TitleDeliveryBusy(talos_error::ErrorCode),
}

pub type QueueDeliveryFault = Arc<dyn Fn(bool) -> TalosResult<()> + Send + Sync>;
pub type ReadStateFault = Arc<
    dyn Fn(&AgentSessionContext) -> AgentFuture<'static, TalosResult<Option<SessionExecutionState>>>
        + Send
        + Sync,
>;
pub type ClearFault = Arc<dyn Fn(&str) -> AgentFuture<'static, TalosResult<()>> + Send + Sync>;
pub type SessionContextPause =
    Arc<dyn Fn(&AgentSessionContext) -> AgentFuture<'static, ()> + Send + Sync>;
pub type EventsPagePause =
    Arc<dyn Fn(&AgentSessionEventsResult) -> AgentFuture<'static, ()> + Send + Sync>;
pub type SessionIdPause = Arc<dyn Fn(&str) -> AgentFuture<'static, ()> + Send + Sync>;

#[derive(Default)]
pub struct TestExecutionFaults {
    pub admission_fault: Arc<Mutex<AdmissionFault>>,
    pub queue_delivery: Option<QueueDeliveryFault>,
    pub before_gate_release: Option<crate::BeforeGateReleaseHook>,
    pub read_state_fault: Option<ReadStateFault>,
    pub clear_fault: Option<ClearFault>,
    pub pause_read_state: Option<SessionContextPause>,
    pub pause_delivery: Option<EventsPagePause>,
    pub pause_fork: Option<SessionIdPause>,
    pub _directory: Option<Arc<tempfile::TempDir>>,
}

impl TestExecutionFaults {
    pub fn take_title_fault(&self) -> Option<TalosError> {
        let mut fault = self.admission_fault.lock().unwrap();
        match &*fault {
            AdmissionFault::TitleDeliveryBusy(code) => {
                let code = *code;
                *fault = AdmissionFault::None;
                Some(TalosError::new(
                    code,
                    "Execution Session maintenance is busy.",
                ))
            }
            _ => None,
        }
    }

    pub fn apply_start_fault(&self, execution: &mut AgentRunExecution) {
        let fault = std::mem::take(&mut *self.admission_fault.lock().unwrap());
        match fault {
            AdmissionFault::None => {}
            fault @ AdmissionFault::TitleDeliveryBusy(_) => {
                *self.admission_fault.lock().unwrap() = fault;
            }
            AdmissionFault::BeforeCommit => {
                execution.admission.permit = AgentAdmissionPermit::new(async {
                    Err(AgentAdmissionUnconfirmed::wrap(TalosError::new(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "Commit delivery disconnected.",
                    )))
                });
            }
            AdmissionFault::AfterCommit => {
                let permit = std::mem::replace(
                    &mut execution.admission.permit,
                    AgentAdmissionPermit::new(async { Ok(()) }),
                );
                execution.admission.permit = AgentAdmissionPermit::new(async move {
                    permit.consume().await?;
                    Err(AgentAdmissionUnconfirmed::wrap(TalosError::new(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "Execution admission confirmation disconnected.",
                    )))
                });
            }
        }
    }

    pub async fn read_override(
        &self,
        session: &AgentSessionContext,
    ) -> Option<TalosResult<Option<SessionExecutionState>>> {
        self.maybe_pause_read_state(session).await;
        Some((self.read_state_fault.as_ref()?)(session).await)
    }

    pub async fn maybe_pause_read_state(&self, session: &AgentSessionContext) {
        if let Some(pause) = &self.pause_read_state {
            pause(session).await;
        }
    }

    pub async fn maybe_pause_delivery(&self, page: &AgentSessionEventsResult) {
        if let Some(pause) = &self.pause_delivery {
            pause(page).await;
        }
    }

    pub async fn maybe_pause_fork(&self, target_session_id: &str) {
        if let Some(pause) = &self.pause_fork {
            pause(target_session_id).await;
        }
    }
}
