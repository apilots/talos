use super::*;
use std::sync::Arc;
use talos_agent::{
    AgentAdmission, AgentAdmissionPermit, AgentProgressEventReceiver, AgentRunExecution,
    AgentRunSettlementReceiver,
};

#[tokio::test]
async fn configuration_gate_is_held_until_actual_settlement() {
    let gate = Arc::new(tokio::sync::RwLock::new(()));
    let (_events, events) = tokio::sync::mpsc::channel(1);
    let (settled, settlement) = tokio::sync::oneshot::channel();
    let execution = guard_execution(
        AgentRunExecution {
            admission: AgentAdmission {
                events: Vec::new(),
                permit: AgentAdmissionPermit::new(async { Ok(()) }),
            },
            events: AgentProgressEventReceiver::new(events),
            settlement: AgentRunSettlementReceiver::new(settlement),
        },
        (Some(gate.clone().read_owned().await), None),
        None,
    );
    execution.admission.permit.consume().await.unwrap();
    assert!(gate.clone().try_write_owned().is_err());
    settled
        .send(Err(talos_error::TalosError::new(
            talos_error::ErrorCode::Cancelled,
            "Invocation was interrupted",
        )))
        .unwrap();
    assert!(execution
        .settlement
        .recv()
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Cancelled));
    assert!(gate.try_write_owned().is_ok());
}
