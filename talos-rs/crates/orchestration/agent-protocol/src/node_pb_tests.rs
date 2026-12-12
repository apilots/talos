use super::*;
use crate::NodeInfo;
#[test]
fn managed_worker_phases_round_trip_without_losing_directory_control_state() {
    use talos_types::ManagedWorkerPhase::*;
    use talos_types::NodeMode;
    for phase in [
        Provisioning,
        Starting,
        WaitingForRegistration,
        Ready,
        Sleeping,
        Stopped,
        Offline,
        Stopping,
        Resetting,
        Deleting,
        Failed,
    ] {
        let value = NodeInfo {
            node_id: "managed".into(),
            display_name: "Managed Talo".into(),
            mode: NodeMode::Remote,
            endpoint: None,
            status: NodeStatus::Enabled,
            health: NodeHealth::Unknown,
            lease_expires_at: None,
            last_heartbeat_at: None,
            created_at: 1,
            updated_at: 2,
            owner_user_id: Some("owner".into()),
            available: false,
            credential_expires_at: None,
            managed_worker_phase: Some(phase),
            system_info: None,
        };
        assert_eq!(decode_info(encode_info(value.clone())).unwrap(), value);
    }
    assert!(crate::generated_pb_codecs::decode_managed_worker_phase(0, invalid_response).is_err());
    assert!(
        crate::generated_pb_codecs::decode_managed_worker_phase(999, invalid_response).is_err()
    );
}

#[test]
fn registration_rejects_unspecified_or_unknown_node_type() {
    for node_type in [0, 3] {
        let error = decode_register(Some(pb::RegisterParams {
            r#type: node_type,
            ..Default::default()
        }))
        .unwrap_err();
        assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    }
}
