use super::*;
use talos_auth::{UserRole, UserType};
use talos_store::node::DatabaseAgentNodeStore;
use talos_types::{ComputerListRequest, GetNodeRequest};

async fn seeded_service() -> (AgentNodeService, ManagedWorkerRecord) {
    let storage = talos_store::in_memory_storage().await.unwrap();
    let service = AgentNodeService::new(Arc::new(DatabaseAgentNodeStore::new(&storage)));
    let record = ManagedWorkerRecord {
        instance_id: "instance".into(),
        owner_user_id: "owner".into(),
        node_id: "managed-node".into(),
        conversation_session_id: "sess_talo".into(),
        short_id: "01234567".into(),
        image: "fixture".into(),
        revision: 1,
        generation: 1,
        desired: Desired::IdleSleep,
        operation: None,
        step: Step::Stable,
        home_ready: true,
        last_activity_at: now(),
        operation_at: now(),
        error: None,
    };
    service.store.reserve_managed_worker(&record).await.unwrap();
    (service, record)
}

#[tokio::test]
async fn managed_worker_management_and_discovery_require_cloud_admin_or_max() {
    let (service, record) = seeded_service().await;
    for actor in [
        Actor::regular("owner"),
        Actor::regular("owner").with_user_type(UserType::Plus),
        Actor::regular("owner").with_user_type(UserType::Pro),
        Actor::regular("owner")
            .with_role(UserRole::Admin)
            .with_auth_disabled(true),
    ] {
        let request = ManagedWorkerActionRequest {
            instance_id: record.instance_id.clone(),
            expected_generation: record.generation,
        };
        let actions = [
            service.read_managed_worker(&actor).await.map(|_| ()),
            service.create_managed_worker(&actor).await.map(|_| ()),
            service
                .start_managed_worker(&actor, request.clone())
                .await
                .map(|_| ()),
            service
                .stop_managed_worker(&actor, request.clone())
                .await
                .map(|_| ()),
            service
                .reset_managed_worker(&actor, request)
                .await
                .map(|_| ()),
            service
                .delete_managed_worker(
                    &actor,
                    DeleteManagedWorkerRequest {
                        instance_id: record.instance_id.clone(),
                        expected_generation: record.generation,
                        confirm_data_loss: true,
                    },
                )
                .await
                .map(|_| ()),
            service
                .acquire_managed_worker(&actor, &record.node_id)
                .await
                .map(|_| ()),
            service
                .read_computer(
                    &actor,
                    GetNodeRequest {
                        node_id: record.node_id.clone(),
                    },
                )
                .await
                .map(|_| ()),
        ];
        for result in actions {
            assert!(result.unwrap_err().is_code(ErrorCode::PermissionDenied));
        }
        let page = service
            .list_computers(
                &actor,
                ComputerListRequest {
                    cursor: None,
                    limit: Some(1),
                    query: None,
                },
            )
            .await
            .unwrap();
        assert!(page.data.is_empty());
        assert_eq!(page.total, 0);
    }
    for actor in [
        Actor::regular("owner").with_role(UserRole::Admin),
        Actor::regular("owner").with_user_type(UserType::Max),
    ] {
        assert_eq!(
            service
                .read_managed_worker(&actor)
                .await
                .unwrap()
                .instance
                .unwrap()
                .node_id,
            record.node_id
        );
        let page = service
            .list_computers(
                &actor,
                ComputerListRequest {
                    cursor: None,
                    limit: Some(10),
                    query: None,
                },
            )
            .await
            .unwrap();
        assert!(page.data.is_empty());
        assert_eq!(page.total, 0);
        let direct = service
            .read_computer(
                &actor,
                talos_types::GetNodeRequest {
                    node_id: record.node_id.clone(),
                },
            )
            .await
            .unwrap();
        assert!(direct.managed_worker_phase.is_some());
    }
    let persisted = service
        .store
        .managed_worker("owner")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(persisted.generation, 1);
    assert!(persisted.desired == Desired::IdleSleep);
}

struct UnusedRuntime;

impl ManagedWorkerRuntime for UnusedRuntime {
    fn ensure_home<'a>(
        &'a self,
        _: &'a WorkerSpec,
        _: HomeCapacity,
        _: &'a [talos_worker_runtime::SeedFile],
        _: talos_worker_runtime::SeedMode,
    ) -> talos_worker_runtime::RuntimeFuture<'a, ()> {
        panic!("authorization tests do not reconcile runtime resources")
    }

    fn ensure_runtime<'a>(
        &'a self,
        _: &'a WorkerSpec,
    ) -> talos_worker_runtime::RuntimeFuture<'a, ()> {
        panic!("authorization tests do not reconcile runtime resources")
    }

    fn set_running<'a>(
        &'a self,
        _: &'a WorkerSpec,
        _: DesiredRuntimeState,
    ) -> talos_worker_runtime::RuntimeFuture<'a, ()> {
        panic!("authorization tests do not reconcile runtime resources")
    }

    fn inspect<'a>(
        &'a self,
        _: &'a WorkerSpec,
    ) -> talos_worker_runtime::RuntimeFuture<'a, talos_worker_runtime::RuntimeObservation> {
        panic!("authorization tests do not reconcile runtime resources")
    }

    fn remove_runtime<'a>(
        &'a self,
        _: &'a WorkerSpec,
    ) -> talos_worker_runtime::RuntimeFuture<'a, ()> {
        panic!("authorization tests do not reconcile runtime resources")
    }

    fn remove_home<'a>(
        &'a self,
        _: &'a RuntimeIdentity,
    ) -> talos_worker_runtime::RuntimeFuture<'a, ()> {
        panic!("authorization tests do not reconcile runtime resources")
    }
}

#[derive(Default)]
struct ManagedAuth(std::sync::atomic::AtomicBool);

#[async_trait::async_trait]
impl talos_auth::AuthService for ManagedAuth {
    async fn logout(&self, _: &talos_auth::RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    async fn verify_access_token(&self, _: &str) -> TalosResult<talos_auth::RequestIdentity> {
        Err(TalosError::authorization_denied())
    }

    fn has_verified_managed_worker_access(&self, user_id: &str) -> bool {
        user_id == "owner" && self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[tokio::test]
async fn managed_background_wake_requires_a_current_cloud_proof_before_changing_intent() {
    use std::sync::atomic::Ordering;
    let (service, record) = seeded_service().await;
    let auth = Arc::new(ManagedAuth::default());
    service
        .install_managed_worker_runtime(
            Arc::new(UnusedRuntime),
            auth.clone(),
            WorkerRuntimeConfig {
                kind: WorkerRuntimeKind::DockerEngine,
                image: "fixture".into(),
                control_plane_endpoint: "https://fixture.invalid".into(),
                trusted_ca_file: None,
                docker_engine: Default::default(),
                kubernetes: Default::default(),
            },
            ServerRuntimePolicy::default(),
            None,
        )
        .unwrap();
    let error = service
        .wake_for_managed_dispatch("owner", &record.node_id)
        .await
        .err()
        .unwrap();
    assert!(error.is_code(ErrorCode::PermissionDenied));
    let unchanged = service
        .store
        .managed_worker("owner")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unchanged.generation, record.generation);
    assert!(unchanged.desired == Desired::IdleSleep);
    auth.0.store(true, Ordering::SeqCst);
    assert_eq!(
        service
            .authorize_session_dispatch("owner", &record.node_id)
            .await
            .unwrap(),
        talos_types::SessionKind::Talo
    );
    assert!(
        service
            .wake_for_managed_dispatch("owner", &record.node_id)
            .await
            .unwrap()
            == ManagedDispatch::Waking
    );
    auth.0.store(false, Ordering::SeqCst);
    let error = service
        .wake_for_managed_dispatch("owner", &record.node_id)
        .await
        .err()
        .unwrap();
    assert!(error.is_code(ErrorCode::PermissionDenied));
    assert!(service
        .authorize_session_dispatch("owner", &record.node_id)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
}

async fn register_managed_worker(
    service: &AgentNodeService,
    record: &ManagedWorkerRecord,
) -> (NodeAuth, talos_types::NodeSystemInfo) {
    use talos_types::{NodeOperatingSystem, NodeSystemInfo};
    let report = NodeSystemInfo {
        os: NodeOperatingSystem::Linux,
        os_version: Some("Ubuntu".into()),
        architecture: "x86_64".into(),
        hostname: Some("managed-worker".into()),
        cpu_model: None,
        logical_cpu_count: 4,
        memory_bytes: 8 * 1024 * 1024 * 1024,
        board_model: None,
        network_interfaces: vec![],
        graphics: vec![],
        worker_version: "test".into(),
    };
    service
        .store
        .rotate_credential(RotateCredentialParams {
            node_id: record.node_id.clone(),
            hash: hash_token("registration-credential"),
            expires_at: now() + 3600,
            now_at: now(),
        })
        .await
        .unwrap();
    service
        .store
        .set_status(talos_store::node::SetNodeStatusParams {
            node_id: record.node_id.clone(),
            status: NodeStatus::Enabled,
            now_at: now(),
        })
        .await
        .unwrap();
    let principal = service
        .authenticate_registration(&NodeAuth {
            node_id: record.node_id.clone(),
            token: "registration-credential".into(),
        })
        .await
        .unwrap();
    let registration = service
        .register(
            &principal,
            RegisterParams {
                node_type: talos_types::NodeType::Managed,
                system_info: Some(report.clone()),
                deployments: vec![agent_protocol::Deployment {
                    agent_id: "talos".into(),
                }],
            },
        )
        .await
        .unwrap();
    let auth = NodeAuth {
        node_id: record.node_id.clone(),
        token: registration.lease_token,
    };
    (auth, report)
}

#[tokio::test]
async fn managed_worker_publication_uses_its_lease_while_user_management_stays_restricted() {
    use agent_protocol::{HeartbeatParams, NodeHealth};
    let (service, record) = seeded_service().await;
    let (auth, report) = register_managed_worker(&service, &record).await;
    assert_eq!(
        service
            .read_registered_computer(&auth)
            .await
            .unwrap()
            .node_id,
        record.node_id
    );
    assert!(service
        .get_node(
            &Actor::regular("owner"),
            GetNodeRequest {
                node_id: record.node_id.clone(),
            }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(service
        .read_registered_computer(&NodeAuth {
            node_id: record.node_id.clone(),
            token: "invalid-lease".into(),
        })
        .await
        .unwrap_err()
        .is_code(ErrorCode::Unauthenticated));
    let lease = service.authenticate_lease(&auth).await.unwrap();
    let heartbeat = service
        .heartbeat(
            &lease,
            HeartbeatParams {
                health: NodeHealth::Healthy,
            },
        )
        .await
        .unwrap();
    service
        .store
        .write_managed_worker(&record, record.generation, Write::Suspend)
        .await
        .unwrap();
    let suspended = service.store.get(&record.node_id).await.unwrap().unwrap();
    assert_eq!(suspended.status, NodeStatus::Disabled);
    assert_eq!(suspended.health, NodeHealth::Unknown);
    assert_eq!(suspended.lease_token_hash, None);
    assert_eq!(suspended.system_info, Some(report));
    assert_eq!(suspended.last_heartbeat_at, Some(heartbeat.received_at));
    assert!(service.authenticate_lease(&auth).await.is_err());
}

#[tokio::test]
async fn managed_worker_info_reports_configured_idle_timeout_seconds() {
    let (service, _record) = seeded_service().await;
    let policy = ServerRuntimePolicy {
        idle_timeout_seconds: 600,
        ..Default::default()
    };
    service
        .install_managed_worker_runtime(
            Arc::new(UnusedRuntime),
            Arc::new(ManagedAuth::default()),
            WorkerRuntimeConfig {
                kind: WorkerRuntimeKind::DockerEngine,
                image: "fixture".into(),
                control_plane_endpoint: "https://fixture.invalid".into(),
                trusted_ca_file: None,
                docker_engine: Default::default(),
                kubernetes: Default::default(),
            },
            policy,
            None,
        )
        .unwrap();
    let actor = Actor::regular("owner").with_user_type(UserType::Max);
    let response = service.read_managed_worker(&actor).await.unwrap();
    let info = response.instance.unwrap();
    assert_eq!(info.idle_timeout_seconds, Some(600));
    let json = serde_json::to_value(&info).unwrap();
    assert_eq!(json["idleTimeoutSeconds"], 600);
    let roundtrip: ManagedWorkerInfo = serde_json::from_value(json).unwrap();
    assert_eq!(roundtrip.idle_timeout_seconds, Some(600));
}

#[tokio::test]
async fn background_maintenance_cannot_wake_a_manually_stopped_worker() {
    let (service, mut record) = managed_service_with_runtime().await;
    record.desired = Desired::ManualStop;
    service
        .store
        .write_managed_worker(&record, record.generation, Write::Checkpoint)
        .await
        .unwrap();
    service
        .wake_for_managed_dispatch("owner", &record.node_id)
        .await
        .unwrap();
    let error = service
        .acquire_managed_dispatch("owner", &record.node_id)
        .await
        .err()
        .unwrap();
    assert!(error.is_code(ErrorCode::ServiceUnavailable));
    let actor = Actor::regular("owner").with_user_type(UserType::Max);
    let error = service
        .acquire_managed_worker(&actor, &record.node_id)
        .await
        .err()
        .unwrap();
    assert!(error.is_code(ErrorCode::ServiceUnavailable));
    let unchanged = service
        .store
        .managed_worker("owner")
        .await
        .unwrap()
        .unwrap();
    assert!(unchanged.desired == Desired::ManualStop);
    assert_eq!(unchanged.generation, record.generation);
}

async fn managed_service_with_runtime() -> (AgentNodeService, ManagedWorkerRecord) {
    use std::sync::atomic::Ordering;
    let (service, record) = seeded_service().await;
    let auth = Arc::new(ManagedAuth::default());
    auth.0.store(true, Ordering::SeqCst);
    service
        .install_managed_worker_runtime(
            Arc::new(UnusedRuntime),
            auth,
            WorkerRuntimeConfig {
                kind: WorkerRuntimeKind::DockerEngine,
                image: "fixture".into(),
                control_plane_endpoint: "https://fixture.invalid".into(),
                trusted_ca_file: None,
                docker_engine: Default::default(),
                kubernetes: Default::default(),
            },
            ServerRuntimePolicy::default(),
            None,
        )
        .unwrap();

    (service, record)
}

#[tokio::test]
async fn offline_reset_fences_the_old_registration_without_a_live_worker() {
    let (service, mut record) = managed_service_with_runtime().await;
    let (auth, _) = register_managed_worker(&service, &record).await;
    let generation = record.generation;
    update_intent(&mut record, Action::Reset).unwrap();
    record.step = Step::RemoveForReset;
    service
        .suspend_managed_worker(&record, generation)
        .await
        .unwrap();
    assert!(service.authenticate_lease(&auth).await.is_err());
    let saved = service
        .store
        .managed_worker("owner")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.generation, generation + 1);
    assert!(saved.step == Step::RemoveForReset);
}

#[tokio::test]
async fn idle_sleep_requires_a_live_worker_acknowledgement() {
    use agent_protocol::RegistrationAdmission;
    let (service, mut record) = managed_service_with_runtime().await;
    let (auth, _) = register_managed_worker(&service, &record).await;
    record.desired = Desired::Running;
    service
        .store
        .write_managed_worker(&record, record.generation, Write::Checkpoint)
        .await
        .unwrap();
    let generation = record.generation;
    update_intent(&mut record, Action::Sleep).unwrap();
    record.desired = Desired::IdleSleep;
    record.step = Step::Stop;
    assert!(service
        .suspend_managed_worker_with_admission(&record, generation)
        .await
        .is_err());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    service
        .mark_registration_published(
            &auth,
            Arc::new(|| Box::pin(async {})),
            Arc::new(move |action| {
                tx.send(action).unwrap();
                Box::pin(async move {
                    if matches!(action, RegistrationAdmission::SleepManaged { .. }) {
                        return Err(TalosError::new(ErrorCode::Timeout, "No acknowledgement."));
                    }
                    Ok(())
                })
            }),
        )
        .await
        .unwrap();
    assert!(service
        .suspend_managed_worker_with_admission(&record, generation)
        .await
        .is_err());
    assert!(matches!(
        rx.try_recv().unwrap(),
        RegistrationAdmission::SleepManaged { .. }
    ));
    assert!(matches!(
        rx.try_recv().unwrap(),
        RegistrationAdmission::Unblock
    ));
    let unchanged = service
        .store
        .managed_worker("owner")
        .await
        .unwrap()
        .unwrap();
    assert!(unchanged.desired == Desired::Running);
    assert_eq!(unchanged.generation, generation);
    service.authenticate_lease(&auth).await.unwrap();
}

#[tokio::test]
async fn background_poll_does_not_wake_an_idle_worker() {
    let (service, mut record) = managed_service_with_runtime().await;
    record.desired = Desired::IdleSleep;
    service
        .store
        .write_managed_worker(&record, record.generation, Write::Checkpoint)
        .await
        .unwrap();
    let actor = Actor::regular("owner").with_user_type(UserType::Max);
    let error = service
        .acquire_running_managed_worker(&actor, &record.node_id)
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::ServiceUnavailable));
    let error = service
        .acquire_running_managed_dispatch("owner", &record.node_id)
        .await
        .err()
        .unwrap();
    assert!(error.is_code(ErrorCode::ServiceUnavailable));
    let unchanged = service
        .store
        .managed_worker("owner")
        .await
        .unwrap()
        .unwrap();
    assert!(unchanged.desired == Desired::IdleSleep);
    assert_eq!(unchanged.generation, record.generation);
    assert_eq!(unchanged.last_activity_at, record.last_activity_at);
}

#[tokio::test]
async fn manual_stop_accepts_confirmed_sleep_but_not_a_lost_running_route() {
    let actor = Actor::regular("owner").with_user_type(UserType::Max);
    for desired in [Desired::IdleSleep, Desired::Running] {
        let (service, mut record) = managed_service_with_runtime().await;
        record.desired = desired;
        service
            .store
            .write_managed_worker(&record, record.generation, Write::Checkpoint)
            .await
            .unwrap();
        let result = service
            .stop_managed_worker(
                &actor,
                ManagedWorkerActionRequest {
                    instance_id: record.instance_id.clone(),
                    expected_generation: record.generation,
                },
            )
            .await;
        let saved = service
            .store
            .managed_worker("owner")
            .await
            .unwrap()
            .unwrap();
        if desired == Desired::IdleSleep {
            result.unwrap();
            assert!(saved.desired == Desired::ManualStop);
            assert_eq!(saved.generation, record.generation + 1);
        } else {
            assert!(result.unwrap_err().is_code(ErrorCode::Conflict));
            assert_eq!(saved.generation, record.generation);
        }
    }
}

#[tokio::test]
async fn retry_wake_is_bound_to_its_session_message_and_current_wake_authority() {
    let (service, record) = managed_service_with_runtime().await;
    let actor = Actor::regular("owner").with_user_type(UserType::Max);
    let node = &record.node_id;
    service
        .store
        .rotate_credential(RotateCredentialParams {
            node_id: node.clone(),
            hash: hash_token("managed-test-credential"),
            expires_at: now() + 3600,
            now_at: now(),
        })
        .await
        .unwrap();
    let nonce = service.begin_retry_wake_grant(node, "session");
    let grant = service
        .retry_wake_token(node, "session", "failed", &nonce)
        .await
        .unwrap()
        .unwrap();
    for (id, source) in [("other", "failed"), ("session", "completed")] {
        let error = service
            .acquire_retry_worker(&actor, node, id, source, Some(&grant), ("client", "input"))
            .await
            .unwrap_err();
        assert!(error.is_code(ErrorCode::RetrySourceMismatch));
    }
    // A historical failure starts a scan but never passes Worker validation.
    let expiry = grant.split('.').nth(1).unwrap().parse().unwrap();
    let replay = ("client", "input");
    assert!(service.restrict_retry_grant(node, "session", &nonce, expiry, replay));
    let scan = service.begin_retry_wake_grant(node, "session");
    assert_ne!(nonce, scan);
    assert!(service.restrict_retry_grant(node, "session", &nonce, expiry, replay));
    assert!(!service.restrict_retry_grant(node, "session", &nonce, expiry, ("other", "input")));
    service.end_retry_wake_window(node, "session");
    assert!(service
        .retry_wake_token(node, "session", "failed", &scan)
        .await
        .unwrap()
        .is_none());
    assert!(service.restrict_retry_grant(node, "session", &nonce, expiry, replay));
    // A confirmed subsequent message or Clear revokes the permission itself,
    // without retaining either operation's generation or delivery position.
    service.invalidate_retry_wake_tokens(node, "session");
    assert!(service
        .retry_wake_token(node, "session", "failed", &nonce)
        .await
        .unwrap()
        .is_none());
    let error = service
        .acquire_retry_worker(
            &actor,
            node,
            "session",
            "failed",
            Some(&grant),
            ("client", "input"),
        )
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::RetrySourceMismatch));
    // Starting a fresh verification cannot make the revoked grant valid again.
    let next = service.begin_retry_wake_grant(node, "session");
    assert_ne!(nonce, next);
    let error = service
        .acquire_retry_worker(
            &actor,
            node,
            "session",
            "failed",
            Some(&grant),
            ("client", "input"),
        )
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::RetrySourceMismatch));
    let saved = service
        .store
        .managed_worker("owner")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.generation, record.generation);
    assert!(saved.desired == Desired::IdleSleep);
}

#[tokio::test]
async fn retry_wake_expires_on_restart_timeout_and_credential_rotation() {
    let (service, record) = managed_service_with_runtime().await;
    let actor = Actor::regular("owner").with_user_type(UserType::Max);
    let node = &record.node_id;
    service
        .store
        .rotate_credential(RotateCredentialParams {
            node_id: node.clone(),
            hash: hash_token("first-credential"),
            expires_at: now() + 3600,
            now_at: now(),
        })
        .await
        .unwrap();
    let nonce = service.begin_retry_wake_grant(node, "session");
    let grant = service
        .retry_wake_token(node, "session", "failed", &nonce)
        .await
        .unwrap()
        .unwrap();
    service
        .store
        .rotate_credential(RotateCredentialParams {
            node_id: node.clone(),
            hash: hash_token("rotated-credential"),
            expires_at: now() + 3600,
            now_at: now(),
        })
        .await
        .unwrap();
    assert!(service
        .acquire_retry_worker(
            &actor,
            node,
            "session",
            "failed",
            Some(&grant),
            ("client", "input")
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::RetrySourceMismatch));
    let grant = service
        .retry_wake_token(node, "session", "failed", &nonce)
        .await
        .unwrap()
        .unwrap();
    let mut restarted = service.clone();
    restarted.admission = Default::default();
    restarted.retry_grants = Default::default();
    assert!(restarted
        .acquire_retry_worker(
            &actor,
            node,
            "session",
            "failed",
            Some(&grant),
            ("client", "input")
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::RetrySourceMismatch));
    service.expire_retry_wake_grant(node, "session");
    assert!(service
        .acquire_retry_worker(
            &actor,
            node,
            "session",
            "failed",
            Some(&grant),
            ("client", "input")
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::RetrySourceMismatch));
    let saved = service
        .store
        .managed_worker("owner")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.generation, record.generation);
    assert!(saved.desired == Desired::IdleSleep);
}
