use super::*;
use agent_protocol::NodeAuth;

#[path = "agent_node_connect_tests.rs"]
mod connect;
#[path = "agent_desktop_rpc_tests.rs"]
mod desktop;

struct Fixture {
    management: NodeManagementRpc,
    control: NodeControlRpc,
    publisher: RemoteNodePublisher,
    credential: pb::NodeCredential,
    catalog: Arc<talos_store::personal_agent::StorageAgentMetadataStore>,
    store: Arc<DatabaseAgentNodeStore>,
    endpoint: Option<String>,
}

impl Fixture {
    async fn new(endpoint: Option<String>) -> Self {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let storage = Arc::new(
            SqliteStorage::new_with_max_connections(":memory:", 1)
                .await
                .unwrap(),
        );
        talos_store::migration::run_migrations(
            storage.pool(),
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
        )
        .await
        .unwrap();
        let store = Arc::new(DatabaseAgentNodeStore::new(&storage));
        let catalog = Arc::new(talos_store::personal_agent::StorageAgentMetadataStore::new(
            storage.clone(),
        ));
        let nodes = AgentNodeService::new(
            store.clone(),
            talos_config::ServerRuntimePolicy::default().node_lease_seconds,
        )
        .with_agent_catalog_store(catalog.clone());
        let sessions = Arc::new(DatabaseSessionStore::new(storage).await.unwrap());
        let publisher = RemoteNodePublisher {
            coordinator_id: uuid::Uuid::new_v4().to_string(),
            connections: Arc::default(),
            coordinator: Arc::new(CoordinatorImpl::new(
                Arc::new(talos_router::RouterImpl::new()),
                sessions.clone(),
                store.clone(),
            )),
        };
        let management = NodeManagementRpc::new(nodes.clone(), Arc::new(TestAuth));
        let control = NodeControlRpc::new(nodes, publisher.clone(), CancellationToken::new());
        let created = management
            .create_node(management_request(
                "user-1",
                pb::CreateNodeRequest {
                    display_name: "Laptop".into(),
                    endpoint: endpoint.clone(),
                    owner_user_id: None,
                    credential_expires_at: chrono::Utc::now().timestamp() + 3600,
                },
            ))
            .await
            .unwrap()
            .into_inner();
        let Some(pb::create_node_response::Result::Created(created)) = created.result else {
            panic!("create failed")
        };
        Self {
            management,
            control,
            publisher,
            credential: created.credential.unwrap(),
            store,
            catalog,
            endpoint,
        }
    }

    async fn connect(
        &self,
        token: &str,
    ) -> (
        tokio::sync::mpsc::Sender<pb::NodeToControlFrame>,
        impl futures_util::Stream<Item = Result<pb::ControlToNodeFrame, Status>>,
    ) {
        use futures_util::StreamExt;
        let (sender, receiver) = tokio::sync::mpsc::channel(8);
        sender
            .send(pb::NodeToControlFrame {
                body: Some(pb::node_to_control_frame::Body::Connect(
                    pb::ConnectNodeRequest {
                        auth: Some(pb::NodeAuth {
                            node_id: self.credential.node_id.clone(),
                            token: token.to_owned(),
                        }),
                        params: Some(pb::Empty {}),
                        stream_heartbeat: false,
                    },
                )),
            })
            .await
            .unwrap();
        let mut stream = self
            .control
            .accept_connection(tokio_stream::wrappers::ReceiverStream::new(receiver).map(Ok))
            .await
            .unwrap()
            .into_inner();
        assert!(matches!(
            stream.next().await.unwrap().unwrap().body,
            Some(pb::control_to_node_frame::Body::Connected(_))
        ));
        (sender, stream)
    }

    fn registration(&self, agent_ids: &[&str]) -> Request<pb::RegisterRequest> {
        Request::new(pb::RegisterRequest {
            auth: Some(self.credential_auth()),
            params: Some(pb::RegisterParams {
                r#type: pb::NodeType::Managed as i32,
                system_info: None,
                deployments: agent_ids
                    .iter()
                    .map(|id| pb::Deployment {
                        agent_id: (*id).into(),
                    })
                    .collect(),
            }),
        })
    }

    fn credential_auth(&self) -> pb::NodeAuth {
        pb::NodeAuth {
            node_id: self.credential.node_id.clone(),
            token: self.credential.token.clone(),
        }
    }

    async fn heartbeat(&self, token: String) {
        let response = self
            .control
            .heartbeat(Request::new(pb::HeartbeatRequest {
                auth: Some(pb::NodeAuth {
                    node_id: self.credential.node_id.clone(),
                    token,
                }),
                params: Some(pb::HeartbeatParams {
                    health: pb::NodeHealth::Healthy as i32,
                }),
            }))
            .await
            .unwrap()
            .into_inner();
        assert!(
            matches!(response.result, Some(pb::heartbeat_response::Result::Accepted(value)) if !value.registration_required)
        );
    }
}

fn registered(response: pb::RegisterResponse) -> String {
    let Some(pb::register_response::Result::Registered(value)) = response.result else {
        panic!("registration failed")
    };
    value.lease_token
}

#[tokio::test]
async fn outbound_registration_renews_without_publishing_and_preserves_uuid_on_restart() {
    let fixture = Fixture::new(/* endpoint */ None).await;
    let lease = registered(
        fixture
            .control
            .register(fixture.registration(&["talos"]))
            .await
            .unwrap()
            .into_inner(),
    );
    fixture.heartbeat(lease.clone()).await;
    let node_id = fixture.credential.node_id.clone();
    let renamed = fixture
        .management
        .update_node(management_request(
            "user-1",
            pb::UpdateNodeRequest {
                node_id: node_id.clone(),
                display_name: "Renamed laptop".into(),
                endpoint: None,
                status: pb::NodeStatus::Enabled as i32,
            },
        ))
        .await
        .unwrap()
        .into_inner();
    let Some(pb::get_node_response::Result::Node(info)) = renamed.result else {
        panic!("rename failed")
    };
    assert_eq!(info.node_id, node_id);
    assert_eq!(info.endpoint, None);
    assert!(!info.available);
    assert!(fixture
        .publisher
        .coordinator
        .select_execution_node("talos", "user-1", None)
        .await
        .is_err());
    let renewal = fixture
        .control
        .renew_lease(Request::new(pb::RenewLeaseRequest {
            auth: Some(pb::NodeAuth {
                node_id: node_id.clone(),
                token: lease.clone(),
            }),
            params: Some(pb::Empty {}),
        }))
        .await
        .unwrap()
        .into_inner();
    assert!(matches!(
        renewal.result,
        Some(pb::renew_lease_response::Result::Renewed(_))
    ));

    // A new control service uses persisted identity and credentials, but has no live connection.
    let restarted_nodes = AgentNodeService::new(
        fixture.store.clone(),
        talos_config::ServerRuntimePolicy::default().node_lease_seconds,
    );
    let restarted_publisher = RemoteNodePublisher {
        coordinator_id: uuid::Uuid::new_v4().to_string(),
        connections: Arc::default(),
        ..fixture.publisher.clone()
    };
    let restarted_control = NodeControlRpc::new(
        restarted_nodes.clone(),
        restarted_publisher,
        CancellationToken::new(),
    );
    let replacement = registered(
        restarted_control
            .register(fixture.registration(&["talos"]))
            .await
            .unwrap()
            .into_inner(),
    );
    let info = restarted_nodes
        .get_node(
            &Actor::regular("user-1"),
            agent_protocol::GetNodeRequest {
                node_id: node_id.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(info.node_id, node_id);
    assert_eq!(info.display_name, "Renamed laptop");
    assert!(!info.available);
    assert_ne!(replacement, lease);
    let stale = restarted_control
        .renew_lease(Request::new(pb::RenewLeaseRequest {
            auth: Some(pb::NodeAuth {
                node_id,
                token: lease,
            }),
            params: Some(pb::Empty {}),
        }))
        .await
        .unwrap()
        .into_inner();
    assert!(matches!(
        stale.result,
        Some(pb::renew_lease_response::Result::Failure(_))
    ));
}

#[tokio::test]
async fn rename_before_first_heartbeat_keeps_identity_and_executable_registration() {
    let fixture = Fixture::new(Some("https://127.0.0.1:18801".into())).await;
    let empty = fixture
        .control
        .register(fixture.registration(&[]))
        .await
        .unwrap()
        .into_inner();
    assert!(
        matches!(empty.result, Some(pb::register_response::Result::Failure(value)) if value.error.as_ref().unwrap().code == pb::ErrorCode::InvalidRequest as i32)
    );
    let lease = registered(
        fixture
            .control
            .register(fixture.registration(&["talos"]))
            .await
            .unwrap()
            .into_inner(),
    );
    let renamed = fixture
        .management
        .update_node(management_request(
            "user-1",
            pb::UpdateNodeRequest {
                node_id: fixture.credential.node_id.clone(),
                display_name: "Renamed laptop".into(),
                endpoint: fixture.endpoint.clone(),
                status: pb::NodeStatus::Enabled as i32,
            },
        ))
        .await
        .unwrap()
        .into_inner();
    let Some(pb::get_node_response::Result::Node(info)) = renamed.result else {
        panic!("update failed")
    };
    assert_eq!(info.node_id, fixture.credential.node_id);
    assert!(!info.available);
    let _connection = fixture.connect(&lease).await;
    fixture.heartbeat(lease).await;
    fixture
        .publisher
        .coordinator
        .select_execution_node("talos", "user-1", None)
        .await
        .unwrap();
    assert!(
        fixture
            .control
            .nodes
            .get_node(
                &Actor::regular("user-1"),
                agent_protocol::GetNodeRequest {
                    node_id: info.node_id
                }
            )
            .await
            .unwrap()
            .available
    );
    let moved = fixture
        .management
        .update_node(management_request(
            "user-1",
            pb::UpdateNodeRequest {
                node_id: fixture.credential.node_id.clone(),
                display_name: "Renamed laptop".into(),
                endpoint: fixture
                    .endpoint
                    .as_ref()
                    .map(|endpoint| endpoint.replace("127.0.0.1", "localhost")),
                status: pb::NodeStatus::Enabled as i32,
            },
        ))
        .await
        .unwrap()
        .into_inner();
    let Some(pb::get_node_response::Result::Node(moved)) = moved.result else {
        panic!("endpoint update failed")
    };
    assert_eq!(moved.node_id, fixture.credential.node_id);
    assert!(moved.lease_expires_at.is_none());
    assert!(fixture
        .publisher
        .coordinator
        .select_execution_node("talos", "user-1", None)
        .await
        .is_err());
    let lease = registered(
        fixture
            .control
            .register(fixture.registration(&["talos"]))
            .await
            .unwrap()
            .into_inner(),
    );
    let _connection = fixture.connect(&lease).await;
    fixture.heartbeat(lease).await;
    fixture
        .publisher
        .coordinator
        .select_execution_node("talos", "user-1", None)
        .await
        .unwrap();
}

#[tokio::test]
async fn product_status_and_rename_share_registration_revocation_without_replacing_fields() {
    let fixture = Fixture::new(Some("https://127.0.0.1:18801".into())).await;
    let lease = registered(
        fixture
            .control
            .register(fixture.registration(&["talos"]))
            .await
            .unwrap()
            .into_inner(),
    );
    let _connection = fixture.connect(&lease).await;
    fixture.heartbeat(lease.clone()).await;
    let owner = Actor::regular("user-1");
    let node_id = fixture.credential.node_id.clone();
    fixture
        .publisher
        .coordinator
        .select_execution_node("talos", "user-1", None)
        .await
        .unwrap();
    let (renamed, disabled) = tokio::join!(
        fixture.control.nodes.rename_computer(
            &owner,
            talos_types::RenameComputerRequest {
                node_id: node_id.clone(),
                display_name: "New laptop name".into(),
            }
        ),
        fixture.control.nodes.set_computer_status(
            &owner,
            talos_types::SetComputerStatusRequest {
                node_id: node_id.clone(),
                status: talos_types::NodeStatus::Disabled,
            }
        ),
    );
    renamed.unwrap();
    disabled.unwrap();
    let info = fixture
        .control
        .nodes
        .read_computer(
            &owner,
            agent_protocol::GetNodeRequest {
                node_id: node_id.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(info.display_name, "New laptop name");
    assert_eq!(info.endpoint, fixture.endpoint);
    assert_eq!(info.status, talos_types::NodeStatus::Disabled);
    assert_eq!(info.lease_expires_at, None);
    assert!(!info.available);
    assert!(fixture
        .publisher
        .coordinator
        .select_execution_node("talos", "user-1", None)
        .await
        .is_err());
    assert!(fixture
        .control
        .nodes
        .authenticate_lease(&NodeAuth {
            node_id: node_id.clone(),
            token: lease
        })
        .await
        .is_err());
    let enabled = fixture
        .control
        .nodes
        .set_computer_status(
            &owner,
            talos_types::SetComputerStatusRequest {
                node_id,
                status: talos_types::NodeStatus::Enabled,
            },
        )
        .await
        .unwrap();
    assert!(!enabled.available);
    assert_eq!(enabled.display_name, "New laptop name");
}

#[tokio::test]
async fn overlapping_unregister_and_register_keep_the_new_registration() {
    let fixture = Fixture::new(Some("https://127.0.0.1:18801".into())).await;
    let lease = registered(
        fixture
            .control
            .register(fixture.registration(&["talos"]))
            .await
            .unwrap()
            .into_inner(),
    );
    let guard = fixture
        .control
        .nodes
        .lock_lifecycle(&fixture.credential.node_id)
        .await;
    let mut unregister = Box::pin(fixture.control.unregister(Request::new(
        pb::UnregisterRequest {
            auth: Some(pb::NodeAuth {
                node_id: fixture.credential.node_id.clone(),
                token: lease.clone(),
            }),
            params: Some(pb::Empty {}),
        },
    )));
    let mut register = Box::pin(fixture.control.register(fixture.registration(&["talos"])));
    // Queue both public lifecycle calls in order, before either can mutate the directory.
    assert!(futures_util::poll!(&mut unregister).is_pending());
    assert!(futures_util::poll!(&mut register).is_pending());
    fixture
        .control
        .nodes
        .authenticate_lease(&NodeAuth {
            node_id: fixture.credential.node_id.clone(),
            token: lease,
        })
        .await
        .unwrap();
    drop(guard);
    let (removed, added) = tokio::join!(unregister, register);
    assert!(matches!(
        removed.unwrap().into_inner().result,
        Some(pb::unregister_response::Result::Completed(_))
    ));
    let lease = registered(added.unwrap().into_inner());
    let _connection = fixture.connect(&lease).await;
    fixture.heartbeat(lease).await;
    fixture
        .publisher
        .coordinator
        .select_execution_node("talos", "user-1", None)
        .await
        .unwrap();
}
