use super::*;

#[test]
fn node_surfaces_require_authenticated_tls_and_a_valid_registration() {
    let mut config = crate::Config::default();
    config.server.control_plane = Some(AgentNodeControlConfig {
        bind_address: "127.0.0.1:18800".into(),
        tls_certificate_file: "server.crt".into(),
        tls_private_key_file: "server.key".into(),
    });
    assert!(config.validate_runtime().is_err());
    config.server.gateway.auth = true;
    config.validate_runtime().unwrap();
    config.worker.registration = Some(serde_yaml::from_str(
        "transport: direct\nnode_id: laptop-1\ncontrol_plane_endpoint: http://localhost:18800\ncredential_file: /tmp/node.credential\ntrusted_ca_file: ca.crt\n",
    ).unwrap());
    assert!(config.validate_runtime().is_err());
    config
        .worker
        .registration
        .as_mut()
        .unwrap()
        .control_plane_endpoint = "https://localhost:18800".into();
    config.validate_runtime().unwrap();
    config.worker.registration.as_mut().unwrap().trusted_ca_file = None;
    config.server.control_plane = None;
    config.validate_runtime().unwrap();
}

#[test]
fn runner_transport_defaults_to_wss_and_round_trips_explicit_carriers() {
    let mut runner: AgentNodeRunnerConfig = serde_yaml::from_str(
        "node_id: laptop-1\ncontrol_plane_endpoint: https://localhost:18800\ncredential_file: /tmp/node.credential\n"
    ).unwrap();
    assert_eq!(runner.transport(), AgentNodeTransport::Outbound);
    for transport in [AgentNodeTransport::Outbound, AgentNodeTransport::Direct] {
        runner.transport = Some(transport);
        let encoded = serde_yaml::to_string(&runner).unwrap();
        assert_eq!(
            serde_yaml::from_str::<AgentNodeRunnerConfig>(&encoded)
                .unwrap()
                .transport(),
            transport
        );
    }
}

#[test]
fn explicit_worker_listener_configuration_is_rejected() {
    assert!(serde_yaml::from_str::<crate::WorkerConfig>(
        "worker_rpc:\n  bind_address: 0.0.0.0:18801\n"
    )
    .is_err());
}

#[test]
fn server_embedded_worker_defaults_on_and_round_trips_opt_out() {
    let default: crate::ServerConfig = serde_yaml::from_str("{}").unwrap();
    assert!(default.embedded_worker);
    let disabled: crate::ServerConfig = serde_yaml::from_str("embedded_worker: false").unwrap();
    assert!(!disabled.embedded_worker);
    let encoded = serde_yaml::to_string(&disabled).unwrap();
    assert!(
        !serde_yaml::from_str::<crate::ServerConfig>(&encoded)
            .unwrap()
            .embedded_worker
    );
}
