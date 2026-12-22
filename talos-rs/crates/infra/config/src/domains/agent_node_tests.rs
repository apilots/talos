use super::*;

#[test]
fn node_network_configuration_requires_https_endpoint_and_credential() {
    let mut config = AgentNodeConfig::default();
    assert!(config.validate().is_ok());

    let runner: AgentNodeRunnerConfig = serde_yaml::from_str(
        "transport: outbound\nnode_id: laptop-1\ncontrol_plane_endpoint: http://localhost:18800\ncredential_file: /tmp/node.credential\ntrusted_ca_file: ca.crt\n",
    )
    .unwrap();
    config.runner = Some(runner);
    assert!(config.validate().is_err());

    config.runner.as_mut().unwrap().control_plane_endpoint = "https://localhost:18800".to_string();
    assert!(config.validate().is_ok());
    config.runner.as_mut().unwrap().trusted_ca_file = None;
    assert!(config.validate().is_ok());

    let registration_only: AgentNodeRunnerConfig = serde_yaml::from_str(
        "node_id: laptop-1\ncontrol_plane_endpoint: https://localhost:18800\ncredential_file: /tmp/node.credential\ntrusted_ca_file: ca.crt\n",
    )
    .unwrap();
    config.runner = Some(registration_only);
    assert!(config.validate().is_ok());
}

#[test]
fn runner_transport_defaults_to_wss_and_round_trips_outbound() {
    let mut runner: AgentNodeRunnerConfig = serde_yaml::from_str(
        "node_id: laptop-1\ncontrol_plane_endpoint: https://localhost:18800\ncredential_file: /tmp/node.credential\n"
    ).unwrap();
    assert_eq!(runner.transport(), AgentNodeTransport::Outbound);
    runner.transport = Some(AgentNodeTransport::Outbound);
    let encoded = serde_yaml::to_string(&runner).unwrap();
    assert_eq!(
        serde_yaml::from_str::<AgentNodeRunnerConfig>(&encoded)
            .unwrap()
            .transport(),
        AgentNodeTransport::Outbound
    );
    assert!(serde_yaml::from_str::<AgentNodeRunnerConfig>(
        "transport: direct\nnode_id: laptop-1\ncontrol_plane_endpoint: https://localhost:18800\ncredential_file: /tmp/node.credential\n"
    )
    .is_err());
}

#[test]
fn retired_agent_node_fields_are_rejected() {
    assert!(serde_yaml::from_str::<AgentNodeConfig>(
        "worker_rpc:\n  bind_address: 0.0.0.0:18801\n"
    )
    .is_err());
    assert!(serde_yaml::from_str::<AgentNodeConfig>("embedded_worker: true\n").is_err());
    assert!(serde_yaml::from_str::<AgentNodeConfig>("control_plane: null\n").is_err());
}
