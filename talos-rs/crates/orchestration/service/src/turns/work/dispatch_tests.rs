use super::*;
use agent_protocol::AgentAdmissionUnconfirmed;
use talos_error::TalosError;

#[test]
fn steer_defers_preflight_and_admission_rejections_but_preserves_uncertainty() {
    for code in [ErrorCode::InvalidRequest, ErrorCode::ResourceNotFound] {
        let error = TalosError::new(code, "live input unavailable");
        assert!(steer_permit(Err(error.clone())).unwrap().is_none());
        assert!(steer_permit(Ok(Err(error.clone()))).unwrap().is_none());
        assert!(matches!(
            steer_permit(Err(AgentAdmissionUnconfirmed::wrap(error))),
            Err(error) if AgentAdmissionUnconfirmed::contains(&error)
        ));
    }
    assert!(steer_permit(Err(TalosError::authorization_denied())).is_err());
}
