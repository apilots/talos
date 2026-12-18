use super::*;

fn adapter(home: &std::path::Path) -> AgentHarnessRpcAdapter {
    let adapter = AgentHarnessRpcAdapter::new(WorkerExecution::new(
        "embedded".into(),
        Arc::new(std::sync::RwLock::new(
            Config::default()
                .with_runtime_paths(talos_config::TalosPaths::from_home(home.to_owned())),
        )),
        vec![],
    ));
    adapter
        .install_node_registration(
            "computer-1",
            Registration {
                lease_token: "remote-lease".into(),
                owner_user_id: "owner".into(),
                validity: agent_protocol::LeaseValidity {
                    server_at: 1,
                    expires_at: 91,
                },
            },
            Instant::now() + Duration::from_secs(90),
        )
        .unwrap();
    adapter
}
fn request(blocked: bool) -> pb::SetRegistrationAdmissionRequest {
    pb::SetRegistrationAdmissionRequest {
        auth: Some(pb::NodeAuth {
            node_id: "computer-1".into(),
            token: "remote-lease".into(),
        }),
        blocked,
        managed_desktop: None,
    }
}
#[tokio::test]
async fn deletion_blocks_remote_credentials_and_stale_admission_without_revoking_local_auth() {
    let home = tempfile::tempdir().unwrap();
    let adapter = adapter(home.path());
    let remote = NodeAuth {
        node_id: "computer-1".into(),
        token: "remote-lease".into(),
    };
    let previously_authorized = adapter.execution.authorize(&remote).unwrap();
    let local = NodeAuth {
        node_id: "embedded".into(),
        token: "private-loopback".into(),
    };
    adapter.execution.install_local_auth(&local).unwrap();
    adapter
        .registration_admission(request(/* blocked */ true))
        .await
        .unwrap();
    assert!(adapter.execution.authorize(&remote).is_err());
    assert!(adapter
        .execution
        .authorize_admission(&previously_authorized)
        .is_err());
    assert!(adapter.execution.authorize(&local).is_ok());
    assert!(adapter.validate_connection_auth(&remote).is_ok());
    adapter
        .registration_admission(request(/* blocked */ false))
        .await
        .unwrap();
    assert!(adapter.execution.authorize(&remote).is_ok());
}
#[tokio::test]
async fn waiting_turn_marker_prevents_registration_deletion_after_worker_restart() {
    let home = tempfile::tempdir().unwrap();
    let adapter = adapter(home.path());
    let context = agent_protocol::AgentSessionContext {
        definition: None,
        agent_id: "default".into(),
        session_id: "waiting".into(),
        workspace: talos_config::EffectiveWorkspace {
            workspace_id: "default".into(),
            user_id: "owner".into(),
            root: home.path().to_owned(),
        },
    };
    let identity = talos_types::AgentTurnRef::new("waiting", "turn-1");
    let mut reservation = adapter
        .execution
        .session_gate
        .reserve(
            &context,
            &identity,
            &uuid::Uuid::new_v4().to_string(),
            &Default::default(),
            session_gate::RunAdmission::NewTurn,
        )
        .unwrap();
    reservation.consuming(&identity).unwrap();
    adapter.execution.session_gate.cleaned(&identity).unwrap();
    drop(reservation);
    let restarted = self::adapter(home.path());
    assert!(restarted
        .registration_admission(request(/* blocked */ true))
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
}

#[tokio::test]
async fn pending_messages_block_only_idle_sleep_and_release_it_when_drained() {
    use pb::set_registration_admission_request::ManagedDesktop;
    let home = tempfile::tempdir().unwrap();
    let mut adapter = adapter(home.path());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    adapter.execution =
        adapter
            .execution
            .with_managed_desktop_admission(Arc::new(move |action, _| {
                tx.send(action).unwrap();
                Box::pin(async { Ok(()) })
            }));
    let queue = &adapter.execution.message_queue;
    let added = queue
        .add(
            "session",
            talos_types::AgentUserInput {
                content: vec![talos_types::AgentUserContent::Text {
                    text: "waiting".into(),
                }],
            },
        )
        .unwrap();
    let mut sleep = request(/* blocked */ true);
    sleep.managed_desktop = Some(ManagedDesktop::IdleBeforeUnixSeconds(100));
    let error = adapter
        .registration_admission(sleep.clone())
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::Conflict));
    assert!(rx.try_recv().is_err());

    let mut stop = request(/* blocked */ true);
    stop.managed_desktop = Some(ManagedDesktop::RejectController(true));
    adapter.registration_admission(stop).await.unwrap();
    assert!(matches!(
        rx.try_recv().unwrap(),
        agent_protocol::RegistrationAdmission::StopManaged
    ));
    adapter
        .registration_admission(request(/* blocked */ false))
        .await
        .unwrap();
    assert!(matches!(
        rx.try_recv().unwrap(),
        agent_protocol::RegistrationAdmission::Unblock
    ));

    queue.delete("session", &added.messages[0].id).unwrap();
    adapter.registration_admission(sleep).await.unwrap();
    assert!(matches!(
        rx.try_recv().unwrap(),
        agent_protocol::RegistrationAdmission::SleepManaged { idle_before: 100 }
    ));
}
