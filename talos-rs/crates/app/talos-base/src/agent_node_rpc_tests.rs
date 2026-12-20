use crate::agent_resource_authorization::tests::session_record;

use agent_client::{AgentNodeClient, AgentSessionDataClient};
use agent_pb as pb;
use agent_pb::agent_node_control_server::AgentNodeControl;
use agent_pb::agent_node_management_server::AgentNodeManagement;
use talos_worker::AgentNodeRunner;

use talos_auth::{RequestIdentity, UserRole};
use talos_coordinator::AgentCoordinator;
use talos_error::TalosResult;
use talos_store::node::{AgentNodeStore, DatabaseAgentNodeStore};
use talos_store::session::{DatabaseSessionStore, SessionStore};
use tokio_util::sync::CancellationToken;

use super::*;

struct TestAuth;

#[tonic::async_trait]
impl AuthService for TestAuth {
    async fn logout(&self, _: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        let (user_id, role) = match token {
            "user-1" => ("user-1", UserRole::User),
            "user-2" => ("user-2", UserRole::User),
            "admin" => ("admin", UserRole::Admin),
            _ => {
                return Err(TalosError::new(
                    ErrorCode::Unauthenticated,
                    "User token is invalid",
                ))
            }
        };
        Ok(RequestIdentity {
            user_id: user_id.into(),
            username: None,
            role,
            user_type: Default::default(),
            auth_disabled: false,
            access_token: Some(token.into()),
        })
    }
}

fn management_request<T>(token: &str, body: T) -> Request<T> {
    let mut request = Request::new(body);
    request
        .metadata_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    request
}

#[tokio::test]
async fn rpc_adapter_enforces_user_owner_and_node_lease_boundaries() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let storage = talos_store::in_memory_storage().await.unwrap();
    let store = Arc::new(DatabaseAgentNodeStore::new(&storage));
    let nodes = AgentNodeService::new(store.clone());
    let sessions = Arc::new(DatabaseSessionStore::new(storage).await.unwrap());
    let coordinator = Arc::new(CoordinatorImpl::new(
        Arc::new(talos_router::RouterImpl::new()),
        sessions.clone(),
        store,
    ));
    let publisher = RemoteNodePublisher {
        wake_hints: sessions.automation_store(),
        coordinator_id: uuid::Uuid::new_v4().to_string(),
        connections: Arc::default(),
        coordinator: coordinator.clone(),
    };
    let management = NodeManagementRpc::new(nodes.clone(), Arc::new(TestAuth));
    let control = NodeControlRpc::new(nodes.clone(), publisher.clone(), CancellationToken::new());

    let created = management
        .create_node(management_request(
            "user-1",
            pb::CreateNodeRequest {
                display_name: "Laptop".into(),
                endpoint: None,
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        ))
        .await
        .unwrap()
        .into_inner();
    let credential = match created.result.unwrap() {
        pb::create_node_response::Result::Created(created) => created.credential.unwrap(),
        _ => panic!("node creation failed"),
    };

    let node_id = credential.node_id.clone();
    let credential = credential.token;
    let denied = management
        .get_node(management_request(
            "user-2",
            pb::GetNodeRequest {
                node_id: node_id.clone(),
            },
        ))
        .await
        .unwrap()
        .into_inner();
    assert!(matches!(
        denied.result,
        Some(pb::get_node_response::Result::Failure(failure))
            if failure.error.as_ref().is_some_and(|error| error.code == pb::ErrorCode::ResourceNotFound as i32)
    ));
    let node_as_user = management
        .get_node(management_request(
            &credential,
            pb::GetNodeRequest {
                node_id: node_id.clone(),
            },
        ))
        .await
        .unwrap()
        .into_inner();
    assert!(matches!(
        node_as_user.result,
        Some(pb::get_node_response::Result::Failure(failure))
            if failure.error.as_ref().is_some_and(|error| error.code == pb::ErrorCode::Unauthenticated as i32)
    ));

    let registered = control
        .register(Request::new(pb::RegisterRequest {
            auth: Some(pb::NodeAuth {
                node_id: node_id.clone(),
                token: credential,
            }),
            params: Some(pb::RegisterParams {
                r#type: pb::NodeType::Managed as i32,
                system_info: None,
                deployments: vec![pb::Deployment {
                    agent_id: "talos".into(),
                }],
            }),
        }))
        .await
        .unwrap()
        .into_inner();
    let lease_token = match registered.result.unwrap() {
        pb::register_response::Result::Registered(registration) => registration.lease_token,
        _ => panic!("node registration failed"),
    };
    assert!(coordinator
        .select_execution_node("talos", "user-1", None)
        .await
        .is_err());
    let renewed = control
        .renew_lease(Request::new(pb::RenewLeaseRequest {
            auth: Some(pb::NodeAuth {
                node_id: node_id.clone(),
                token: lease_token.clone(),
            }),
            params: Some(pb::Empty {}),
        }))
        .await
        .unwrap()
        .into_inner();
    assert!(matches!(
        renewed.result,
        Some(pb::renew_lease_response::Result::Renewed(_))
    ));

    let rotated = management
        .rotate_credential(management_request(
            "admin",
            pb::RotateCredentialRequest {
                node_id: node_id.clone(),
                expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        ))
        .await
        .unwrap()
        .into_inner();
    assert!(matches!(
        rotated.result,
        Some(pb::credential_response::Result::Credential(_))
    ));
    assert!(coordinator
        .select_execution_node("talos", "user-1", None)
        .await
        .is_err());
    let stale = control
        .heartbeat(Request::new(pb::HeartbeatRequest {
            auth: Some(pb::NodeAuth {
                node_id: node_id.clone(),
                token: lease_token,
            }),
            params: Some(pb::HeartbeatParams {
                health: pb::NodeHealth::Healthy as i32,
            }),
        }))
        .await
        .unwrap()
        .into_inner();
    assert!(matches!(
        stale.result,
        Some(pb::heartbeat_response::Result::Failure(failure))
            if failure.error.as_ref().is_some_and(|error| error.code == pb::ErrorCode::Unauthenticated as i32)
    ));
}

#[tokio::test]
async fn tls_client_and_runner_register_then_unregister_over_grpc() {
    let directory = tempfile::tempdir().unwrap();
    let certificate = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let certificate_pem = certificate.cert.pem();
    let certificate_path = directory.path().join("control.crt");
    let private_key_path = directory.path().join("control.key");
    std::fs::write(&certificate_path, certificate_pem.as_bytes()).unwrap();
    std::fs::write(&private_key_path, certificate.signing_key.serialize_pem()).unwrap();

    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = socket.local_addr().unwrap();
    drop(socket);

    let storage = talos_store::in_memory_storage().await.unwrap();
    let store = Arc::new(DatabaseAgentNodeStore::new(&storage));
    let nodes = AgentNodeService::new(store.clone());
    let sessions = Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap());
    let created = nodes
        .create_node(
            &Actor::regular("user-1"),
            agent_protocol::CreateNodeRequest {
                display_name: "Laptop".into(),
                endpoint: Some(format!("https://{address}")),
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let node_id = created.node.node_id.clone();
    let mut session = session_record();
    session.execution_node_id = node_id.clone();
    sessions.insert_session_record(&session).await.unwrap();
    let coordinator = Arc::new(CoordinatorImpl::new(
        Arc::new(talos_router::RouterImpl::new()),
        sessions.clone(),
        store.clone(),
    ));
    let server = NodeRpcServer::new(
        &talos_config::AgentNodeControlConfig {
            bind_address: address.to_string(),
            tls_certificate_file: certificate_path.clone(),
            tls_private_key_file: private_key_path,
        },
        nodes.clone(),
        Arc::new(TestAuth),
        crate::agent_node_rpc::RemoteNodePublisher::new(
            coordinator.clone(),
            uuid::Uuid::new_v4().to_string(),
            sessions.automation_store(),
        )
        .unwrap(),
    )
    .unwrap();
    let stop_server = CancellationToken::new();
    let server_task = tokio::spawn(server.run(stop_server.clone()));

    let client = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match AgentNodeClient::connect(
                &format!("https://{address}"),
                agent_client::AgentTlsTrust::Certificate(certificate_pem.as_bytes().to_vec()),
            )
            .await
            {
                Ok(client) if client.get_node("user-1", &node_id).await.is_ok() => break client,
                _ => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
            }
        }
    })
    .await
    .unwrap();
    let ticket = nodes
        .issue_worker_enrollment(&Actor::regular("owner"))
        .await
        .unwrap();
    let personal = client
        .redeem_worker_enrollment(&ticket.code, "Personal computer")
        .await
        .unwrap();
    assert_eq!(personal.node.owner_user_id.as_deref(), Some("owner"));
    assert!(client
        .redeem_worker_enrollment(&ticket.code, "Replay")
        .await
        .is_err());
    let resources = AgentSessionDataClient::connect(
        &format!("https://{address}"),
        agent_client::AgentTlsTrust::Certificate(certificate_pem.as_bytes().to_vec()),
        agent_protocol::NodeAuth {
            node_id: node_id.clone(),
            token: created.credential.token.clone(),
        },
    )
    .await
    .unwrap();
    let lease_events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let resources_for_lease = resources.clone();
    let lease_events_for_observer = lease_events.clone();
    let worker_home = tempfile::tempdir().unwrap();
    let adapter = talos_worker::AgentHarnessRpcAdapter::new(talos_worker::WorkerExecution::new(
        node_id.clone(),
        Arc::new(std::sync::RwLock::new(
            talos_config::Config::default().with_runtime_paths(
                talos_config::TalosPaths::from_home(worker_home.path().into()),
            ),
        )),
        Vec::new(),
    ));
    let observed_adapter = adapter.clone();
    let stop_node = CancellationToken::new();
    let runner = AgentNodeRunner::new(
        client,
        node_id.clone(),
        created.credential.token,
        vec![agent_protocol::Deployment {
            agent_id: "talos".into(),
        }],
    )
    .with_lease_observer(Arc::new(move |update| {
        let registered = update.is_some();
        if let Some(update) = update {
            observed_adapter.install_registration(
                agent_protocol::Registration {
                    lease_token: update.auth.token.clone(),
                    validity: update.validity,
                    owner_user_id: update.owner_user_id,
                },
                update.deadline,
            )?;
            resources_for_lease.update_auth(update.auth)?;
        } else {
            observed_adapter.clear_registration();
        }
        lease_events_for_observer.lock().unwrap().push(registered);
        Ok(())
    }))
    .with_execution_adapter(adapter);
    let node_task = tokio::spawn(runner.run(stop_node.clone()));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if lease_events.lock().unwrap().contains(&true) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // The published legacy method must not expose a reverse file transport.
    let channel = tonic::transport::Endpoint::from_shared(format!("https://{address}"))
        .unwrap()
        .tls_config(tonic::transport::ClientTlsConfig::new().ca_certificate(
            tonic::transport::Certificate::from_pem(certificate_pem.as_bytes()),
        ))
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut legacy = pb::agent_session_data_rpc_client::AgentSessionDataRpcClient::new(channel);
    let auth = resources.current_auth();
    let status = legacy
        .resolve_attachments(pb::ResolveAttachmentsRequest {
            auth: Some(pb::NodeAuth {
                node_id: auth.node_id,
                token: auth.token,
            }),
            params: Some(pb::ResolveAttachmentsParams {
                project_id: None,
                file_ids: vec!["file-1".into()],
            }),
            caller: Some(pb::CoordinatorCallContext {
                session: Some(agent_protocol::harness_pb::encode_session_context(
                    agent_protocol::AgentSessionContext::from_saved_ids(
                        session.agent_id,
                        session.id,
                        session.workspace_id,
                        session.user_id,
                    ),
                )),
                ..Default::default()
            }),
        })
        .await
        .unwrap_err();
    assert_eq!(status.code(), tonic::Code::Unimplemented);
    stop_node.cancel();
    node_task.await.unwrap().unwrap();
    assert_eq!(*lease_events.lock().unwrap(), vec![true, false]);
    assert!(store
        .get(&node_id)
        .await
        .unwrap()
        .unwrap()
        .lease_token_hash
        .is_none());
    assert!(coordinator
        .select_execution_node("talos", "user-1", None)
        .await
        .is_err());
    stop_server.cancel();
    server_task.await.unwrap().unwrap();
}

#[path = "agent_node_lifecycle_tests.rs"]
mod lifecycle;

#[path = "desktop_registration_tests.rs"]
mod desktop_registration_tests;

#[path = "application_automation_worker_tests.rs"]
mod automation_worker_business;
