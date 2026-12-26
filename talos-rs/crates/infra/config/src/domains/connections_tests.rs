use super::*;

#[test]
fn registration_requires_matching_https_issuer_and_credential() {
    let mut config = ConnectionsConfig::default();
    assert!(config.validate().is_ok());
    config.registration = Some(ConnectionsRegistration {
        node_id: "laptop-1".into(),
        issuer: "http://localhost:18800".into(),
        credential_file: "/tmp/node.credential".into(),
    });
    config.base_url = "http://localhost:18800".into();
    assert!(config.validate().is_err());
    config.base_url = "https://localhost:18800".into();
    config.registration.as_mut().unwrap().issuer = config.base_url.clone();
    assert!(config.validate().is_ok());
    config.trusted_ca_file = Some("ca.crt".into());
    assert!(config.validate().is_ok());
}

#[test]
fn registration_round_trips_with_shared_trust() {
    let config: ConnectionsConfig = serde_yaml::from_str(
        "base_url: https://localhost:18800\ntrusted_ca_file: ca.crt\nregistration:\n  node_id: laptop-1\n  issuer: https://localhost:18800\n  credential_file: /tmp/node.credential\n",
    ).unwrap();
    let encoded = serde_yaml::to_string(&config).unwrap();
    let decoded: ConnectionsConfig = serde_yaml::from_str(&encoded).unwrap();
    assert_eq!(decoded.registration.unwrap().issuer, config.base_url);
    assert_eq!(decoded.trusted_ca_file, config.trusted_ca_file);
}

#[test]
fn retired_agent_node_fields_are_rejected() {
    for field in ["worker_rpc", "embedded_worker", "control_plane", "runner"] {
        assert!(serde_yaml::from_str::<ConnectionsConfig>(&format!("{field}: null")).is_err());
    }
}

#[test]
fn registration_keeps_its_issuer_when_the_same_origin_is_spelled_differently() {
    let config: ConnectionsConfig = serde_yaml::from_str(
        "base_url: https://PRIVATE.example:443/\nregistration:\n  node_id: workstation\n  issuer: https://private.example\n  credential_file: /private/host.credential\n",
    ).unwrap();
    config.validate().unwrap();
    assert_eq!(
        config.registration.unwrap().issuer,
        "https://private.example"
    );
}
