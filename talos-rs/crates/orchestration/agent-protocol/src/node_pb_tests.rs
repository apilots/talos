use super::*;
#[test]
fn managed_worker_phases_round_trip_without_losing_directory_control_state() {
    use talos_types::ManagedWorkerPhase::*;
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
    assert!(decode_managed_phase(0).is_err());
    assert!(decode_managed_phase(999).is_err());
}

#[test]
fn registration_accepts_short_node_types_and_old_worker_clients() {
    use talos_types::NodeType;

    for (name, node_type, legacy) in [
        (
            "personal",
            NodeType::Personal,
            pb::NodeProductOwner::Computer,
        ),
        ("managed", NodeType::Managed, pb::NodeProductOwner::Server),
    ] {
        for request in [
            pb::RegisterParams {
                r#type: Some(name.into()),
                ..Default::default()
            },
            pb::RegisterParams {
                product_owner: legacy as i32,
                ..Default::default()
            },
        ] {
            let params = decode_register(Some(request)).unwrap();
            assert_eq!(params.node_type, node_type);
            let wire = encode_register(params);
            assert_eq!(wire.r#type.as_deref(), Some(name));
            assert_eq!(wire.product_owner, legacy as i32);
        }
    }
}

#[test]
fn registration_rejects_missing_invalid_or_conflicting_node_type() {
    for (name, legacy) in [
        (None, 0),
        (Some(""), 2),
        (Some("server"), 0),
        (Some("personal"), 2),
    ] {
        let error = decode_register(Some(pb::RegisterParams {
            r#type: name.map(str::to_owned),
            product_owner: legacy,
            ..Default::default()
        }))
        .unwrap_err();
        assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    }
}
