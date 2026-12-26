use super::*;

#[test]
fn identity_survives_restart_and_preserves_other_configuration() {
    let home = tempfile::tempdir().unwrap();
    let conf = home.path().join("conf");
    std::fs::create_dir_all(&conf).unwrap();
    let path = conf.join("talos.yaml");
    std::fs::write(
        &path,
        "timezone: Asia/Shanghai\nconnections:\n  base_url: https://connections.talos.love\n",
    )
    .unwrap();
    let store = YamlConfigStore::new(path.clone());
    let runner = ConnectionsRegistration {
        node_id: "a03f484f-dfb3-4bf8-8796-35c6ce239d31".into(),
        issuer: "https://connections.talos.love".into(),
        credential_file: conf.join("computer.credential"),
    };
    store.begin_node_enrollment(None).unwrap();
    assert!(store.begin_node_enrollment(None).is_err());
    store
        .save_node_identity(&runner, "PRIVATE_NODE_TOKEN")
        .unwrap();
    let reopened = YamlConfigStore::new(path.clone());
    assert_eq!(
        reopened
            .load_connections()
            .unwrap()
            .registration
            .unwrap()
            .node_id,
        runner.node_id
    );
    assert!(!reopened.node_enrollment_pending().unwrap());
    assert!(!home.path().join(".computer-enrollment.json").exists());
    assert!(!home.path().join(".computer-enrollment.lock").exists());
    assert!(reopened.begin_node_enrollment(None).is_err());
    let yaml = std::fs::read_to_string(path).unwrap();
    assert!(yaml.contains("Asia/Shanghai"));
    assert!(!yaml.contains("PRIVATE_NODE_TOKEN"));
    assert_eq!(
        std::fs::read_to_string(&runner.credential_file).unwrap(),
        "PRIVATE_NODE_TOKEN"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&runner.credential_file)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        // Once recovery has completed, normal startup must not need to create
        // another lock in a mounted read-only configuration directory.
        std::fs::remove_file(reopened.lock_path()).unwrap();
        std::fs::set_permissions(&conf, std::fs::Permissions::from_mode(0o500)).unwrap();
        let registered = reopened.complete_node_enrollment(&runner.node_id, "PRIVATE_NODE_TOKEN");
        std::fs::set_permissions(&conf, std::fs::Permissions::from_mode(0o700)).unwrap();
        registered.unwrap();
    }
}

#[test]
fn failed_credential_save_keeps_uuid_for_recovery() {
    let home = tempfile::tempdir().unwrap();
    let conf = home.path().join("conf");
    std::fs::create_dir_all(&conf).unwrap();
    let path = conf.join("talos.yaml");
    std::fs::write(&path, "{}").unwrap();
    let store = YamlConfigStore::new(path);
    let runner: ConnectionsRegistration = serde_yaml::from_str(&format!(
        "node_id: stable-uuid\nissuer: https://connections.talos.love\ncredential_file: {}\n",
        conf.join("credential").display()
    ))
    .unwrap();
    std::fs::create_dir(&runner.credential_file).unwrap();
    assert!(store.save_node_identity(&runner, "TOKEN").is_err());
    let reopened = YamlConfigStore::new(conf.join("talos.yaml"));
    assert!(reopened.node_enrollment_pending().unwrap());
    assert!(reopened.begin_node_enrollment(None).is_err());
    assert_eq!(
        store
            .load_connections()
            .unwrap()
            .registration
            .unwrap()
            .node_id,
        "stable-uuid"
    );
    std::fs::remove_dir(&runner.credential_file).unwrap();
    reopened
        .save_node_identity(&runner, "RECOVERED_TOKEN")
        .unwrap();
    assert!(!reopened.node_enrollment_pending().unwrap());
    assert!(!home.path().join(".computer-enrollment.json").exists());
    assert!(!home.path().join(".computer-enrollment.lock").exists());
    assert_eq!(
        std::fs::read_to_string(&runner.credential_file).unwrap(),
        "RECOVERED_TOKEN"
    );
}

#[test]
fn concurrent_creation_and_retry_after_rejection_do_not_duplicate_enrollment() {
    let home = tempfile::tempdir().unwrap();
    let conf = home.path().join("conf");
    std::fs::create_dir_all(&conf).unwrap();
    let path = conf.join("talos.yaml");
    std::fs::write(&path, "{}").unwrap();
    let attempts = 8;
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(attempts));
    let joins: Vec<_> = (0..attempts)
        .map(|_| {
            let path = path.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                YamlConfigStore::new(path).begin_node_enrollment(None)
            })
        })
        .collect();
    let results: Vec<_> = joins.into_iter().map(|join| join.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert!(results
        .iter()
        .filter_map(|result| result.as_ref().err())
        .all(|error| error.is_code(ErrorCode::Conflict)));
    let reopened = YamlConfigStore::new(path.clone());
    assert!(reopened.node_enrollment_pending().unwrap());
    assert!(reopened
        .begin_node_enrollment(None)
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    reopened.cancel_node_creation().unwrap();
    assert!(!home.path().join(".computer-enrollment.json").exists());
    assert!(!home.path().join(".computer-enrollment.lock").exists());
    let restarted = YamlConfigStore::new(path);
    restarted.begin_node_enrollment(None).unwrap();
    assert!(restarted.node_enrollment_pending().unwrap());
    // Unreadable or damaged state cannot be treated as an empty registration.
    std::fs::write(home.path().join(".computer-enrollment.json"), "{").unwrap();
    assert!(restarted.node_enrollment_pending().is_err());
    assert!(restarted.begin_node_enrollment(None).is_err());
}
