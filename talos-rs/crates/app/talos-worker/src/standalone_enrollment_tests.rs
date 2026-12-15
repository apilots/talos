use super::*;
use agent_protocol::{NodeCredential, NodeHealth, NodeInfo, NodeStatus};

fn fixture() -> (tempfile::TempDir, Config, YamlConfigStore) {
    let home = tempfile::tempdir().unwrap();
    let paths = talos_config::TalosPaths::from_home(home.path().into());
    std::fs::create_dir_all(&paths.conf_dir).unwrap();
    std::fs::write(&paths.config_file, "agent_node:\n  runner: null\n").unwrap();
    let config = Config::default().with_runtime_paths(paths);
    let store = YamlConfigStore::new(config.source_path());
    (home, config, store)
}

fn created() -> CreatedNode {
    let node_id = uuid::Uuid::new_v4().to_string();
    CreatedNode {
        node: NodeInfo {
            node_id: node_id.clone(),
            display_name: "Personal".into(),
            mode: NodeMode::Remote,
            endpoint: None,
            status: NodeStatus::Enabled,
            health: NodeHealth::Unknown,
            lease_expires_at: None,
            last_heartbeat_at: None,
            created_at: 0,
            updated_at: 0,
            owner_user_id: Some("alice".into()),
            available: false,
            credential_expires_at: Some(3600),
            managed_worker_phase: None,
            system_info: None,
        },
        credential: NodeCredential {
            node_id,
            token: "private-node-token".into(),
            expires_at: 3600,
        },
    }
}

#[tokio::test]
async fn saves_outbound_identity_once_and_never_overwrites_it() {
    let (_home, mut config, store) = fixture();
    let node = created();
    let id = node.node.node_id.clone();
    persist(&mut config, &store, node).unwrap();
    assert!(!store.node_enrollment_pending().unwrap());
    let runner = store.load_agent_node().unwrap().runner.unwrap();
    assert_eq!(runner.transport(), AgentNodeTransport::Outbound);
    assert_eq!(runner.control_plane_endpoint, "https://agent.talos.love");
    assert_eq!(runner.node_id, id);
    let token =
        super::super::read_credential(&runner.credential_file, &config.talos_paths().conf_dir)
            .unwrap();
    assert_eq!(token, "private-node-token");
    assert!(!std::fs::read_to_string(config.source_path())
        .unwrap()
        .contains(&token));
    assert_eq!(
        setup(&mut config, &"a".repeat(43))
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::Conflict
    );
    assert!(setup(&mut config, "\n").await.unwrap());
    assert_eq!(store.load_agent_node().unwrap().runner.unwrap().node_id, id);
    std::fs::remove_file(&runner.credential_file).unwrap();
    assert!(setup(&mut config, "").await.is_err());
    assert!(setup(&mut config, &"b".repeat(43)).await.is_err());
    assert!(!store.node_enrollment_pending().unwrap());
}

#[tokio::test]
async fn requests_code_only_for_fresh_installations() {
    let (_home, mut config, store) = fixture();
    assert!(!setup(&mut config, "").await.unwrap());
    assert!(!store.node_enrollment_pending().unwrap());
    store.begin_node_enrollment(None).unwrap();
    for code in ["", &"a".repeat(43)] {
        assert_eq!(
            setup(&mut config, code).await.unwrap_err().error_code(),
            ErrorCode::Conflict
        );
    }
    assert!(store.node_enrollment_pending().unwrap());
}

#[tokio::test]
async fn rejects_untrusted_destinations_and_bad_codes_before_network_or_persistence() {
    let (home, mut config, store) = fixture();
    assert!(setup(&mut config, "short").await.is_err());
    let ca = home.path().join("ca.pem");
    std::fs::write(&ca, "test-ca").unwrap();
    config.cloud.agent_trusted_ca_file = Some(ca);
    for endpoint in [
        "https://agent.talos.love",
        "https://example.invalid",
        "http://127.0.0.1:1234",
        "https://127.0.0.1:443@evil.invalid",
    ] {
        config.cloud.agent_base_url = endpoint.into();
        assert!(enrollment_trust(&config.cloud).is_err());
    }
    config.cloud.agent_base_url = "https://127.0.0.1:1234".into();
    assert!(matches!(
        enrollment_trust(&config.cloud).unwrap(),
        AgentTlsTrust::Certificate(_)
    ));
    assert!(!store.node_enrollment_pending().unwrap());
}

#[test]
fn rejects_mismatched_credential_without_written_identity() {
    let (_home, mut config, store) = fixture();
    let mut node = created();
    node.credential.node_id = "different-node".into();
    assert!(persist(&mut config, &store, node).is_err());
    assert!(store.load_agent_node().unwrap().runner.is_none());
}

#[tokio::test(start_paused = true)]
async fn failed_or_stalled_exchange_can_retry_without_clearing_state() {
    let (_home, mut config, store) = fixture();
    let failed = async { Err(TalosError::internal("offline")) };
    assert!(exchange(&mut config, &store, failed).await.is_err());
    let stalled = std::future::pending();
    assert_eq!(
        exchange(&mut config, &store, stalled)
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::Timeout
    );
    assert!(!store.node_enrollment_pending().unwrap());
    assert!(store.load_agent_node().unwrap().runner.is_none());
    exchange(&mut config, &store, async { Ok(created()) })
        .await
        .unwrap();
    assert!(setup(&mut config, "").await.unwrap());
}

#[test]
fn late_response_cannot_override_a_pending_enrollment() {
    let (_home, mut config, store) = fixture();
    store.begin_node_enrollment(None).unwrap();
    assert!(persist(&mut config, &store, created()).is_err());
    assert!(store.node_enrollment_pending().unwrap());
    assert!(store.load_agent_node().unwrap().runner.is_none());
}

#[test]
fn failed_credential_write_does_not_publish_an_unusable_runner() {
    let (_home, mut config, store) = fixture();
    let node = created();
    let path = config
        .talos_paths()
        .conf_dir
        .join(format!("{}.credential", node.node.node_id));
    std::fs::create_dir(path).unwrap();
    assert!(persist(&mut config, &store, node).is_err());
    assert!(!store.node_enrollment_pending().unwrap());
    assert!(store.load_agent_node().unwrap().runner.is_none());
    persist(&mut config, &store, created()).unwrap();
}
